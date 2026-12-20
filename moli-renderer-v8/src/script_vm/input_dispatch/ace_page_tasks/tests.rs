use crate::dom::native::DomHost;
use crate::network::ResourceRequestClient;
use crate::parser::HtmlParser;
use crate::runtime::{PageDomManipulationTestFamily, PageVmTaskExecutorTestHarness};
use crate::script_vm::{ScriptVm, ScriptVmDefaultWorldBootstrap, StandaloneScriptVmHarness};
use url::Url;

fn handle(vm: &ScriptVm, id: &str) -> crate::dom::NodeId {
    vm._context_host
        .borrow()
        .dom_host()
        .element_handle_by_id(id)
        .unwrap()
}

#[test]
fn ace_date_and_time_changes_set_user_validity_before_notifying_listeners() {
    let mut vm = new_parsed_test_vm(
        "https://ace.test/",
        "<!doctype html><input type=date required id=t value=2025-01-02><input type=time id=s required>",
    );
    let text = handle(&vm, "t");
    let time = handle(&vm, "s");
    vm.eval(r#"
        const changes = [];
        for (const field of document.querySelectorAll('input')) {
            for (const name of ['input','change']) {
                field.addEventListener(name, () => changes.push(field.id + ':' +
                    (field.matches(':user-valid') ? 'valid' : field.matches(':user-invalid') ? 'invalid' : 'pristine')));
            }
        }
    "#).unwrap();
    vm.replace_control_text(text, "2025-01-02").unwrap();
    vm.replace_control_text(time, "").unwrap();
    assert_eq!(
        vm.eval("document.querySelectorAll(':user-valid').length")
            .unwrap(),
        "0"
    );
    vm.replace_control_text(text, "").unwrap();
    vm.replace_control_text(time, "12:45").unwrap();
    assert_eq!(
        vm.eval("changes.join(',')").unwrap(),
        "t:invalid,t:invalid,s:valid,s:valid"
    );
}

#[test]
fn select_validates_target_and_all_values_before_changing_selection() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        "<div id=other></div><select id=s><option value=a>A</option><option selected value=b>B</option></select>",
    );
    vm.eval("globalThis.events = []; const s = document.getElementById('s'); for (const type of ['input','change']) s.addEventListener(type, e => events.push(e.type))").unwrap();
    let other = handle(&vm, "other");
    assert!(vm.select_control_values(other, &["a".into()]).is_err());
    let select = handle(&vm, "s");
    for values in [
        vec!["missing".into()],
        vec!["a".into(), "missing".into()],
        vec!["a".into(), "b".into()],
    ] {
        assert!(vm.select_control_values(select, &values).is_err());
        assert_eq!(
            vm.eval("JSON.stringify([s.value, events])").unwrap(),
            r#"["b",[]]"#
        );
    }
}

#[test]
fn select_emits_events_only_for_changes_to_the_actual_selected_options() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        "<select id=s><option selected value=a>A</option><option value=b>B</option></select>",
    );
    vm.eval("globalThis.events = []; const s = document.getElementById('s'); for (const type of ['input','change']) s.addEventListener(type, e => events.push([e.type,e.isTrusted,s.value]))").unwrap();
    let select = handle(&vm, "s");
    assert!(vm.select_control_values(select, &["a".into()]).unwrap());
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        "[]",
        "dirty state alone is not a selection change"
    );
    assert!(
        vm.select_control_values(select, &["b".into(), "b".into()])
            .unwrap()
    );
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["input",true,"b"],["change",true,"b"]]"#
    );
    vm.eval("events.length = 0").unwrap();
    assert!(vm.select_control_values(select, &[]).unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([s.selectedIndex, events])")
            .unwrap(),
        r#"[-1,[["input",true,""],["change",true,""]]]"#
    );
    vm.eval("events.length = 0").unwrap();
    assert!(vm.select_control_values(select, &[]).unwrap());
    assert_eq!(vm.eval("JSON.stringify(events)").unwrap(), "[]");
}

#[test]
fn select_value_actions_update_selectedcontent_before_events() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        "<!doctype html><select id=s><button><selectedcontent></selectedcontent></button>
         <option value=a selected>one</option><option value=b><b>two</b></option></select>",
    );
    let select = handle(&vm, "s");
    vm.eval(
        r#"
        const select = document.getElementById('s');
        const content = select.querySelector('selectedcontent');
        const events = [];
        for (const type of ['input', 'change']) {
          select.addEventListener(type, () => events.push([type, select.value, content.innerHTML]));
        }
        "#,
    )
    .unwrap();
    vm.select_control_values(select, &["b".into()]).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["input","b","<b>two</b>"],["change","b","<b>two</b>"]]"#
    );
    vm.eval("events.length = 0; const clone = content.firstChild")
        .unwrap();
    vm.select_control_values(select, &["b".into()]).unwrap();
    assert_eq!(
        vm.eval("content.firstChild === clone && !events.length")
            .unwrap(),
        "true"
    );
    vm.select_control_values(select, &["a".into()]).unwrap();
    vm.select_control_values(select, &[]).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["input","a","one"],["change","a","one"],["input","",""],["change","",""]]"#
    );
}

#[test]
fn select_uses_the_live_multiple_attribute_and_option_identities() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        "<select id=s multiple><option value=a>A1</option><option value=a>A2</option><option value=b>B</option></select>",
    );
    let select = handle(&vm, "s");
    assert!(
        vm.select_control_values(select, &["a".into(), "b".into()])
            .unwrap()
    );
    assert_eq!(
        vm.eval("JSON.stringify(Array.from(document.getElementById('s').options, o=>o.selected))")
            .unwrap(),
        "[true,true,true]"
    );
    vm.eval("document.getElementById('s').multiple = false")
        .unwrap();
    assert!(
        vm.select_control_values(select, &["a".into(), "b".into()])
            .is_err()
    );
    assert!(vm.select_control_values(select, &["a".into()]).unwrap());
    assert_eq!(
        vm.eval("JSON.stringify(Array.from(document.getElementById('s').options, o=>o.selected))")
            .unwrap(),
        "[true,false,false]"
    );
}

#[test]
fn explicit_submit_does_not_click_a_default_button_and_enter_keeps_implicit_rules() {
    for buttons in ["", "<button disabled>first</button><button>second</button>"] {
        let mut vm = new_parsed_test_vm(
            "https://submit.test/",
            &format!("<form id=f><input id=query><input>{buttons}</form>"),
        );
        vm.eval("globalThis.events = []; const f = document.getElementById('f'); f.addEventListener('click', e=>events.push('click')); f.addEventListener('submit', e=>{events.push(e.submitter ? e.submitter.id : null); e.preventDefault()}); document.getElementById('query').focus()").unwrap();
        vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify(events)").unwrap(),
            "[]",
            "implicit submission is blocked"
        );
        for id in ["query", "f"] {
            let target = handle(&vm, id);
            vm.submit_control_form(target).unwrap();
        }
        assert_eq!(
            vm.eval("JSON.stringify(events)").unwrap(),
            "[null,null]",
            "explicit submission must not search for or click a button"
        );
    }
}

#[tokio::test]
async fn explicit_submit_reuses_validation_and_submitter_overrides() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let document = HtmlParser::SCRIPTING_ENABLED.parse(
        Url::parse("https://submit.test/").unwrap(),
        "<form id=f action='/default'><input required name=q><button id=send name=button value=send formaction='/override' formnovalidate>send</button></form>".to_owned(),
    );
    let mut vm =
        PageVmTaskExecutorTestHarness::new_with_dom_host(DomHost::from_dom(document), &loader);
    vm.eval("globalThis.events = []; const f=document.getElementById('f'); f.addEventListener('click', ()=>events.push('click')); f.addEventListener('submit', e=>events.push(e.submitter.id))").unwrap();
    let form = handle(&vm, "f");
    vm.submit_control_form(form).unwrap();
    assert!(
        !vm.has_ready_dom_manipulation_family_for_test(
            PageDomManipulationTestFamily::FormNavigation
        )
    );
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "invalid form is not submitted"
    );
    assert_eq!(vm.eval("JSON.stringify(events)").unwrap(), "[]");
    let button = handle(&vm, "send");
    vm.submit_control_form(button).unwrap();
    assert_eq!(vm.eval("JSON.stringify(events)").unwrap(), r#"["send"]"#);
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
    assert!(
        vm.run_one_dom_manipulation_body_for_test(PageDomManipulationTestFamily::FormNavigation)
            .await
            .unwrap()
    );
    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("submitter skips validation and chooses action");
    assert_eq!(
        pending.url.as_str(),
        "https://submit.test/override?q=&button=send"
    );
}

#[test]
fn replace_control_text_selects_the_editing_host_natively_without_selectstart() {
    let mut vm = new_parsed_test_vm(
        "https://replace-control-text.test/",
        "<div id=editor contenteditable>old <b>text</b></div>",
    );
    let editor = handle(&vm, "editor");
    vm.eval(
        r#"
        const host = document.getElementById('editor'), sel = getSelection(), events = [];
        host.focus();
        sel.collapse(host.firstChild, 1);
        document.createRange = Range.prototype.selectNodeContents =
          sel.selectAllChildren = sel.removeAllRanges = sel.addRange =
          () => events.push('public selection API');
        host.addEventListener('selectstart', e => { events.push(e.type); e.preventDefault(); });
        host.addEventListener('beforeinput', e => {
          events.push([e.type, sel.anchorNode === host, sel.anchorOffset,
                       sel.focusNode === host, sel.focusOffset, sel.toString()]);
          if (e.data === 'cancel') e.preventDefault();
        });
        host.addEventListener('input', e => events.push([e.type, e.inputType, e.data]));
        "#,
    )
    .unwrap();
    assert!(!vm.replace_control_text(editor, "cancel").unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([host.innerHTML, ...events.splice(0)])")
            .unwrap(),
        r#"["old <b>text</b>",["beforeinput",true,0,true,2,"old text"]]"#
    );
    assert!(vm.replace_control_text(editor, "done").unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([host.innerHTML, ...events])")
            .unwrap(),
        r#"["done",["beforeinput",true,0,true,2,"old text"],["input","insertText","done"]]"#
    );
}

#[test]
fn replace_control_text_stops_if_focus_detaches_the_editor() {
    let mut vm = new_parsed_test_vm(
        "https://replace-control-text.test/",
        "<div id=editor contenteditable>old</div>",
    );
    let editor = handle(&vm, "editor");
    vm.eval(
        r#"
        const host = document.getElementById('editor'), events = [];
        host.addEventListener('focus', () => host.remove());
        host.addEventListener('beforeinput', e => events.push(e.type));
        "#,
    )
    .unwrap();
    assert!(!vm.replace_control_text(editor, "new").unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([host.isConnected, host.textContent, events])")
            .unwrap(),
        r#"[false,"old",[]]"#
    );
}

#[test]
fn replace_control_text_replaces_entire_value_with_surrogate_pairs() {
    let mut vm = new_parsed_test_vm(
        "https://replace-control-text.test/",
        "<html><body><input id='input'><textarea id='textarea'></textarea></body></html>",
    );

    for control in ["input", "textarea"] {
        vm.eval(&format!(
            "(() => {{ const control = document.getElementById('{control}'); \
             control.value = 'A😀B'; control.focus(); }})()"
        ))
        .expect("text control should be focused");
        let handle = vm
            ._context_host
            .borrow()
            .active_element_handle()
            .expect("text control should have an active handle");

        assert!(
            vm.replace_control_text(handle, "done")
                .expect("complete text replacement should succeed")
        );
        assert_eq!(
            vm.eval(&format!(
                "(() => {{ const control = document.getElementById('{control}'); \
                 return JSON.stringify([control.value, control.selectionStart, \
                 control.selectionEnd]); }})()"
            ))
            .expect("replacement value and selection should be readable"),
            r#"["done",4,4]"#,
            "{control} must not retain text after a surrogate pair"
        );
    }
}

fn new_parsed_test_vm(url: &str, markup: &str) -> StandaloneScriptVmHarness {
    let _js_runtime = crate::JsRuntime::initialize();
    let document =
        HtmlParser::SCRIPTING_ENABLED.parse(Url::parse(url).expect("test url"), markup.to_owned());
    let page_task_queue = crate::page_task_queue::PageTaskQueueTestHarness::new();
    let post_domcontentloaded_page_task_sender =
        page_task_queue.owner_attached_runtime_page_task_sender_for_test();
    let page_task_front_injection_tx = page_task_queue.parser_boundary_sender();
    let page_runtime_task_source = page_task_queue.residence();
    ScriptVmDefaultWorldBootstrap::standalone_from_dom_host_for_test(
        DomHost::from_dom(document),
        post_domcontentloaded_page_task_sender,
        page_task_front_injection_tx,
    )
    .expect("script vm bootstrap should succeed")
    .finish()
    .map(|mut vm| {
        vm.install_page_task_residence_for_executor_test(page_runtime_task_source);
        vm
    })
    .expect("script vm finish should succeed")
}

#[test]
fn bulk_selection_notifies_only_after_the_effective_choice_changes() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        "<!doctype html><select id=s><option value=a>A<option value=a>Another<option value=b>B</select>",
    );
    let select = handle(&vm, "s");
    vm.eval(
        r#"
        const select = document.getElementById('s');
        const changes = [];
        for (const type of ['input', 'change']) {
            select.addEventListener(type, () => changes.push(type + ':' + select.selectedIndex));
        }
    "#,
    )
    .unwrap();
    for values in [
        vec!["a".into()],
        vec![],
        vec![],
        vec!["a".into()],
        vec!["b".into()],
    ] {
        assert!(vm.select_control_values(select, &values).unwrap());
    }
    assert_eq!(
        vm.eval("changes.join(',')").unwrap(),
        "input:-1,change:-1,input:0,change:0,input:2,change:2"
    );
}
