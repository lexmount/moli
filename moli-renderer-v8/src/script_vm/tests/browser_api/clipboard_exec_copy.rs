use super::*;

fn copy_command_vm(tag: &str) -> StandaloneScriptVmHarness {
    let mut vm = new_storage_test_vm("https://clipboard-command.test/");
    grant_test_clipboard_permissions(&mut vm);
    vm.eval(&r#"
if (!document.documentElement) document.appendChild(document.createElement('html'));
if (!document.body) document.documentElement.appendChild(document.createElement('body'));
globalThis.control = document.createElement('$TAG');
document.body.appendChild(control); control.value = 'A🦊BC';control.focus();control.setSelectionRange(1,3);
globalThis.events=[];globalThis.savedTransfer=null;
for(const type of ['beforecopy','copy'])document.addEventListener(type,e=>{
  savedTransfer=e.clipboardData;
  events.push([type,e.target===control,e.constructor.name,e.isTrusted,e.bubbles,e.cancelable,e.composed,Array.from(e.clipboardData.types),e.clipboardData.getData('text/plain')]);
});
navigator.clipboard.writeText('seed');'ready'
"#.replace("$TAG",tag)).unwrap();
    vm
}

fn activated_copy_eval(vm: &mut StandaloneScriptVmHarness, script: &str) -> String {
    vm.publish_layout_for_test().unwrap();
    vm._context_host
        .borrow_mut()
        .notify_user_activation(crate::native_bridge::OwnerDispatchScope::Top);
    let result = vm.eval(script);
    vm._context_host
        .borrow_mut()
        .consume_transient_user_activation(crate::native_bridge::OwnerDispatchScope::Top);
    result.expect("activated copy command")
}

fn copied_text(vm: &mut ScriptVm) -> String {
    vm.eval("navigator.clipboard.readText().then(value=>globalThis.copiedText=value);'read'")
        .unwrap();
    vm.eval("copiedText").unwrap()
}

#[test]
fn exec_copy_commits_contents_and_presentation_style_together() {
    for (listener, text, style) in [
        ("", "🦊", "unspecified"),
        (
            "document.addEventListener('copy', e => {e.clipboardData.setData('text/plain', 'author');e.preventDefault()})",
            "author",
            "unspecified",
        ),
        (
            "document.addEventListener('copy', e => e.preventDefault())",
            "seed",
            "inline",
        ),
    ] {
        let mut vm = copy_command_vm("input");
        vm.eval("navigator.clipboard.write([new ClipboardItem({'text/plain': 'seed'}, {presentationStyle: 'inline'})])")
            .unwrap();
        vm.eval(listener).unwrap();
        assert_eq!(
            activated_copy_eval(&mut vm, "document.execCommand('copy')"),
            "true"
        );
        assert_eq!(copied_text(&mut vm), text, "{listener}");
        vm.eval("navigator.clipboard.read().then(([item]) => globalThis.clipboardStyle = item.presentationStyle)")
            .unwrap();
        assert_eq!(vm.eval("clipboardStyle").unwrap(), style, "{listener}");
    }
}

#[test]
fn exec_copy_dispatches_trusted_events_and_copies_text_control_selections() {
    for tag in ["input", "textarea"] {
        let mut vm = copy_command_vm(tag);
        assert_eq!(
            activated_copy_eval(
                &mut vm,
                "JSON.stringify([document.queryCommandSupported('copy'),document.queryCommandEnabled('copy'),document.execCommand('copy')])"
            ),
            "[true,true,true]"
        );
        assert_eq!(copied_text(&mut vm), "🦊");
        let events: serde_json::Value =
            serde_json::from_str(&vm.eval("JSON.stringify(events)").unwrap()).unwrap();
        let expected = |name| {
            serde_json::json!([name, true, "ClipboardEvent", true, true, true, true, [], ""])
        };
        assert_eq!(
            events,
            serde_json::json!([
                expected("beforecopy"),
                expected("beforecopy"),
                expected("copy")
            ])
        );
        assert_eq!(vm.eval("JSON.stringify([savedTransfer.types.length,savedTransfer.items.length,savedTransfer.getData('text/plain'),control.value])").unwrap(),r#"[0,0,"","A🦊BC"]"#);
    }
}

#[test]
fn exec_copy_requires_activation_and_checks_the_receiver_document() {
    let mut vm = copy_command_vm("input");
    assert_eq!(vm.eval("JSON.stringify([document.queryCommandSupported('copy'),document.queryCommandEnabled('copy'),document.execCommand('copy'),events.length])").unwrap(),"[true,false,false,0]");
    assert_eq!(copied_text(&mut vm), "seed");
    assert_eq!(
        activated_copy_eval(
            &mut vm,
            r#"(() => {
const detached=document.implementation.createHTMLDocument('');
const xml=new DOMParser().parseFromString('<root/>','application/xml');
let error;try{xml.execCommand('copy')}catch(e){error=e.name}
return JSON.stringify([detached.queryCommandSupported('copy'),detached.queryCommandEnabled('copy'),detached.execCommand('copy'),error]);
})()"#
        ),
        r#"[false,false,false,"InvalidStateError"]"#
    );
    assert_eq!(copied_text(&mut vm), "seed");
}

#[test]
fn exec_copy_preserves_unfocused_selections_and_respects_passwords_and_empty_selections() {
    for (setup, enabled, clipboard, event_count) in [
        ("control.readOnly=true", true, "🦊", 3),
        ("control.disabled=true", true, "🦊", 3),
        ("control.blur()", true, "🦊", 3),
        (
            "control.blur();control.setSelectionRange(3,5)",
            true,
            "🦊",
            3,
        ),
        (
            "getSelection().removeAllRanges();control.blur();control.focus()",
            true,
            "🦊",
            3,
        ),
        (
            "control.blur();control.value='xyz';control.value='A🦊BC'",
            false,
            "seed",
            3,
        ),
        ("control.blur();control.select()", true, "A🦊BC", 3),
        ("control.type='password'", false, "seed", 0),
        ("control.setSelectionRange(1,1)", false, "seed", 3),
        ("getSelection().removeAllRanges()", false, "seed", 3),
    ] {
        let mut vm = copy_command_vm("input");
        vm.eval(setup).unwrap();
        assert_eq!(
            activated_copy_eval(
                &mut vm,
                "JSON.stringify([document.queryCommandEnabled('copy'),document.execCommand('copy')])"
            ),
            format!("[{enabled},true]"),
            "{setup}"
        );
        assert_eq!(copied_text(&mut vm), clipboard, "{setup}");
        assert_eq!(
            vm.eval("events.length").unwrap(),
            event_count.to_string(),
            "{setup}"
        );
    }
}

#[test]
fn exec_copy_honors_event_cancellation_and_selection_changes() {
    for (listener, clipboard) in [
        (
            "document.addEventListener('copy',e=>{e.clipboardData.setData('text/plain','author');e.preventDefault()})",
            "author",
        ),
        (
            "document.addEventListener('copy',e=>e.preventDefault())",
            "seed",
        ),
        (
            "document.addEventListener('copy',e=>e.clipboardData.setData('text/plain','ignored'))",
            "🦊",
        ),
        (
            "document.addEventListener('copy',()=>control.setSelectionRange(3,5))",
            "BC",
        ),
        (
            "document.addEventListener('copy',()=>control.remove())",
            "seed",
        ),
    ] {
        let mut vm = copy_command_vm("input");
        vm.eval(listener).unwrap();
        assert_eq!(
            activated_copy_eval(&mut vm, "document.execCommand('copy')"),
            "true"
        );
        assert_eq!(copied_text(&mut vm), clipboard, "{listener}");
    }
    let mut vm = copy_command_vm("input");
    vm.eval("control.setSelectionRange(1,1);document.addEventListener('beforecopy',e=>{e.clipboardData.setData('text/plain','before');e.preventDefault()})").unwrap();
    assert_eq!(
        activated_copy_eval(
            &mut vm,
            "JSON.stringify([document.queryCommandEnabled('copy'),document.execCommand('copy')])"
        ),
        "[true,true]"
    );
    assert_eq!(copied_text(&mut vm), "before");
}

#[test]
fn exec_copy_rejects_nested_commands_and_uses_native_event_constructors_and_values() {
    let mut vm = copy_command_vm("input");
    vm.eval(r#"
globalThis.nested=[];
document.addEventListener('copy',()=>nested.push(document.execCommand('copy'),document.execCommand('insertText',false,'nested')));
globalThis.ClipboardEvent=function(){throw Error('author constructor')};
Object.defineProperty(control,'value',{get(){throw Error('author value')}});
Object.defineProperty(control,'selectionStart',{get(){throw Error('author selectionStart')}});
'installed'
"#).unwrap();
    for _ in 0..2 {
        assert_eq!(
            activated_copy_eval(&mut vm, "document.execCommand('copy')"),
            "true"
        )
    }
    assert_eq!(
        vm.eval("JSON.stringify(nested)").unwrap(),
        "[false,false,false,false]"
    );
    assert_eq!(copied_text(&mut vm), "🦊");
}

#[test]
fn exec_copy_uses_the_document_dom_selection_without_author_getters() {
    let mut vm = copy_command_vm("input");
    vm.eval(
        r#"
const text=document.createElement('div');text.textContent='A🦊BC';document.body.appendChild(text);
getSelection().selectAllChildren(text);
globalThis.getSelection=()=>{throw Error('author Selection')};
Selection.prototype.toString=()=>{throw Error('author Selection text')};
Range.prototype.toString=()=>{throw Error('author Range text')};
'installed'
"#,
    )
    .unwrap();
    assert_eq!(
        activated_copy_eval(&mut vm, "document.execCommand('copy')"),
        "true"
    );
    assert_eq!(copied_text(&mut vm), "A🦊BC");
}

#[test]
fn exec_copy_keeps_parent_and_child_document_selections_separate() {
    let mut vm = copy_command_vm("input");
    vm.eval(r#"
globalThis.iframe=document.createElement('iframe');document.body.appendChild(iframe);
globalThis.childDocument=iframe.contentDocument;
const child=childDocument.createElement('input');child.value='child';childDocument.body.appendChild(child);child.focus();child.setSelectionRange(1,4);
globalThis.childCopies=0;childDocument.addEventListener('copy',e=>{if(e.isTrusted && e instanceof iframe.contentWindow.ClipboardEvent)childCopies++});
'installed'
"#).unwrap();
    assert_eq!(
        activated_copy_eval(&mut vm, "childDocument.execCommand('copy')"),
        "true"
    );
    assert_eq!(copied_text(&mut vm), "hil");
    assert_eq!(vm.eval("childCopies").unwrap(), "1");
    assert_eq!(
        activated_copy_eval(&mut vm, "document.execCommand('copy')"),
        "true"
    );
    assert_eq!(copied_text(&mut vm), "🦊");
    vm.eval("iframe.remove()").unwrap();
    assert_eq!(
        activated_copy_eval(
            &mut vm,
            "JSON.stringify([childDocument.queryCommandSupported('copy'),childDocument.execCommand('copy')])"
        ),
        "[false,false]"
    );
    assert_eq!(copied_text(&mut vm), "🦊");
}

#[test]
fn exec_copy_preserves_preformatted_text_and_collapses_normal_whitespace() {
    for (white_space, expected) in [
        ("normal", "First Second"),
        ("pre", "First\r\nSecond"),
        ("pre-wrap", "First\r\nSecond"),
    ] {
        let mut vm = copy_command_vm("input");
        vm.eval(&format!(r#"
const text=document.createElement('div');document.body.appendChild(text);
text.style.whiteSpace='{white_space}';text.textContent='First\r\nSecond';getSelection().selectAllChildren(text);
'installed'
"#)).unwrap();
        assert_eq!(
            activated_copy_eval(&mut vm, "document.execCommand('copy')"),
            "true"
        );
        assert_eq!(copied_text(&mut vm), expected, "{white_space}");
    }
}

#[test]
fn native_copy_normalizes_lf_without_rewriting_lone_cr_in_preformatted_text() {
    for (text, expected) in [
        ("a\nb", "a\r\nb"),
        ("a\rb", "a\rb"),
        ("a\r\nb", "a\r\nb"),
        ("a\n\rb", "a\r\n\rb"),
    ] {
        let mut vm = copy_command_vm("input");
        let text = serde_json::to_string(text).unwrap();
        vm.eval(&format!(r#"const pre=document.createElement('pre');pre.textContent={text};document.body.appendChild(pre);getSelection().selectAllChildren(pre);'ready'"#)).unwrap();
        assert_eq!(
            activated_copy_eval(&mut vm, "document.execCommand('copy')"),
            "true"
        );
        assert_eq!(copied_text(&mut vm), expected);
    }
}

fn copied_html(vm: &ScriptVm) -> Option<String> {
    vm._context_host
        .borrow()
        .browser_context_runtime()
        .clipboard_data_for_type("text/html")
        .map(|bytes| String::from_utf8(bytes).unwrap())
}

#[test]
fn exec_copy_preserves_table_context_and_clips_rows_at_dom_boundaries() {
    let mut vm = copy_command_vm("textarea");
    vm.eval(r#"
const table = document.body.appendChild(document.createElement("table"));
table.innerHTML = "<tbody><tr><td>AX</td><td><b>BY</b></td><td>CZ</td></tr><tr><td>next</td></tr></tbody>";
const body = table.firstChild;
const [first, second] = body.rows;
const a = first.cells[0].firstChild, c = first.cells[2].firstChild;
const sel = getSelection();
Range.prototype.cloneContents = Node.prototype.cloneNode = () => { throw Error("JS clone") };
"#).unwrap();
    let row = "<tr><td>AX</td><td><b>BY</b></td><td>CZ</td></tr>";
    for (set, expected) in [
        ("sel.setBaseAndExtent(a, 0, body, 1)", row),
        ("sel.setBaseAndExtent(body, 0, first, 3)", row),
        ("sel.setBaseAndExtent(body, 1, a, 0)", row),
        ("sel.setBaseAndExtent(a, 0, second, 0)", row),
        (
            "sel.setBaseAndExtent(a, 1, c, 1)",
            "<tr><td>X</td><td><b>BY</b></td><td>C</td></tr>",
        ),
        (
            "sel.setBaseAndExtent(first, 1, first, 2)",
            "<tr><td><b>BY</b></td></tr>",
        ),
    ] {
        vm.eval(set).unwrap();
        assert_eq!(
            activated_copy_eval(&mut vm, "document.execCommand('copy')"),
            "true"
        );
        assert_eq!(
            copied_html(&vm).unwrap(),
            format!("<table><tbody>{expected}</tbody></table>"),
            "{set}"
        );
    }
    vm.eval("control.focus(); control.select()").unwrap();
    assert_eq!(
        activated_copy_eval(&mut vm, "document.execCommand('copy')"),
        "true"
    );
    assert_eq!(copied_html(&vm), None);
}

#[test]
fn exec_copy_uses_live_markup_and_leaves_the_source_style_alone() {
    let mut vm = copy_command_vm("input");
    vm.eval(r#"
const host = document.body.appendChild(document.createElement("div"));
host.innerHTML = "<a href='/doc'><em>abc</em></a><span style='opacity:.2!important;color:red'>target</span><i hidden>hidden</i><b style='user-select:none'>unselectable</b>";
const sel = getSelection();
sel.selectAllChildren(host.firstChild);
document.addEventListener("copy", () => sel.selectAllChildren(host), {once:true});
"#).unwrap();
    assert_eq!(
        activated_copy_eval(&mut vm, "document.execCommand('copy')"),
        "true"
    );
    let html = copied_html(&vm).unwrap();
    assert!(
        html.contains(r#"<a href="https://clipboard-command.test/doc"><em>abc</em></a>"#),
        "{html}"
    );
    assert!(
        html.contains("color: red") && html.contains("target"),
        "{html}"
    );
    for excluded in ["opacity", "hidden", "unselectable"] {
        assert!(!html.contains(excluded), "{html}");
    }
    assert_eq!(
        vm.eval("host.children[1].style.getPropertyPriority('opacity')")
            .unwrap(),
        "important"
    );
    assert_eq!(copied_text(&mut vm), "abctarget");
}
