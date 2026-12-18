use super::*;

fn editor() -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://number-input.test/",
        "<!doctype html><form><input type=number name=amount step=any required></form>",
    );
    vm.eval(
        r#"
        window.n = document.querySelector('input');
        window.state = () => JSON.stringify([n.value, n.validity.badInput,
            n.validity.valueMissing, new FormData(n.form).get('amount'), n.selectionStart]);
        n.focus();
        "#,
    )
    .unwrap();
    vm
}

fn press(vm: &mut StandaloneScriptVmHarness, key: &str) {
    let code = match key {
        "." => "Period".to_owned(),
        "+" => "Equal".to_owned(),
        "-" => "Minus".to_owned(),
        "e" | "E" => "KeyE".to_owned(),
        "x" => "KeyX".to_owned(),
        "ArrowLeft" | "Backspace" => key.to_owned(),
        _ => format!("Digit{key}"),
    };
    let insert = key.len() == 1;
    let text = if insert { key } else { "" };
    vm.dispatch_key_event("keydown", key, &code, text, 0, false, insert)
        .unwrap();
    vm.dispatch_key_event("keyup", key, &code, "", 0, false, false)
        .unwrap();
}

fn type_text(vm: &mut StandaloneScriptVmHarness, text: &str) {
    for ch in text.chars() {
        press(vm, &ch.to_string());
    }
}

#[test]
fn incomplete_number_survives_default_value_changes_without_leaking_into_form_data() {
    let mut vm = editor();
    type_text(&mut vm, "1.");
    assert_eq!(vm.eval("state()").unwrap(), r#"["1",false,false,"1",null]"#);
    type_text(&mut vm, "e");
    assert_eq!(
        vm.eval("n.defaultValue = '7'; state()").unwrap(),
        r#"["",true,true,"",null]"#
    );
    press(&mut vm, "Backspace");
    type_text(&mut vm, "2");
    assert_eq!(
        vm.eval("state()").unwrap(),
        r#"["1.2",false,false,"1.2",null]"#
    );
    type_text(&mut vm, "E-");
    assert_eq!(vm.eval("state()").unwrap(), r#"["",true,true,"",null]"#);
    type_text(&mut vm, "3");
    assert_eq!(vm.eval("n.value").unwrap(), "1.2E-3");
}

#[test]
fn number_editor_respects_sign_positions_and_filters_before_replacing_a_selection() {
    let mut vm = editor();
    type_text(&mut vm, "1e+1");
    press(&mut vm, "ArrowLeft");
    press(&mut vm, "ArrowLeft");
    vm.eval("window.events=[];n.onbeforeinput=e=>events.push(e.data);n.oninput=()=>events.push(n.value)").unwrap();
    type_text(&mut vm, "-+");
    assert_eq!(
        vm.eval("JSON.stringify([n.valueAsNumber, events])")
            .unwrap(),
        r#"[10,["-","+"]]"#
    );
    press(&mut vm, "ArrowLeft");
    press(&mut vm, "ArrowLeft");
    type_text(&mut vm, "-");
    assert_eq!(vm.eval("n.valueAsNumber").unwrap(), "-10");
    vm.eval("n.select()").unwrap();
    type_text(&mut vm, "x");
    assert_eq!(vm.eval("n.value").unwrap(), "-1e+1");
    type_text(&mut vm, "+.7.8e1e.2");
    assert_eq!(vm.eval("n.value").unwrap(), ".78e12");
}

#[test]
fn assigning_resetting_and_changing_type_discard_incomplete_number_text() {
    let mut vm = editor();
    type_text(&mut vm, "-");
    assert_eq!(
        vm.eval("n.value='1.'; state()").unwrap(),
        r#"["",false,true,"",null]"#
    );
    type_text(&mut vm, "2.");
    vm.eval("n.value=n.value").unwrap();
    type_text(&mut vm, "3");
    assert_eq!(vm.eval("n.value").unwrap(), "23");
    type_text(&mut vm, "e");
    assert_eq!(
        vm.eval("n.defaultValue='4';n.form.reset();state()")
            .unwrap(),
        r#"["4",false,false,"4",null]"#
    );
    vm.eval("n.value=''").unwrap();
    type_text(&mut vm, "5.");
    assert_eq!(vm.eval("n.type='text'; n.value").unwrap(), "5");
    assert_eq!(
        vm.eval("n.type='number';state()").unwrap(),
        r#"["5",false,false,"5",null]"#
    );
}

#[test]
fn undo_and_redo_preserve_number_edits_while_change_compares_public_values() {
    let mut vm = editor();
    vm.eval("window.changes=[]; n.onchange=()=>changes.push(n.value)")
        .unwrap();
    type_text(&mut vm, "1e-");
    assert_eq!(vm.eval("n.blur();JSON.stringify(changes)").unwrap(), "[]");
    vm.eval("n.focus()").unwrap();
    type_text(&mut vm, "2");
    assert_eq!(vm.eval("n.value").unwrap(), "1e-2");
    assert_eq!(
        vm.eval("document.execCommand('undo');state()").unwrap(),
        r#"["",true,true,"",null]"#
    );
    assert_eq!(
        vm.eval("document.execCommand('redo');n.blur();JSON.stringify(changes)")
            .unwrap(),
        r#"["1e-2"]"#
    );
}

#[test]
fn number_input_distinguishes_filtered_text_from_an_incomplete_exponent() {
    let mut vm = editor();
    vm.eval("window.edits=[]; n.oninput=e=>edits.push(e.data)")
        .unwrap();
    assert!(!vm.insert_text_into_active_control("abc").unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([n.validity.badInput,edits])")
            .unwrap(),
        "[false,[]]"
    );
    assert!(vm.insert_text_into_active_control("1x-2").unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([n.validity.badInput,edits])")
            .unwrap(),
        r#"[true,["1-2"]]"#
    );
    press(&mut vm, "ArrowLeft");
    press(&mut vm, "ArrowLeft");
    press(&mut vm, "e");
    assert_eq!(vm.eval("n.value").unwrap(), "1e-2");
}
