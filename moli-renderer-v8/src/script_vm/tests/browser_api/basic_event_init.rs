use super::*;

#[test]
fn toggle_event_converts_new_state_before_old_state_and_source() {
    let mut vm = new_parsed_test_vm(
        "https://toggle-event-converts-new-state.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const log = [];
  const marker = {};
  const type = {toString() { log.push('type'); return 'toggle'; }};
  try {
    new ToggleEvent(type, {
      get source() { log.push('source'); return null; },
      get oldState() { log.push('old'); throw marker; },
      get newState() {
        log.push('new');
        return {toString() { log.push('string'); return 'open'; }};
      },
      get composed() { log.push('composed'); return false; }
    });
    return 'accepted';
  } catch (error) {
    if (error !== marker) throw error;
  }
  return log.join('|');
})()
"#,
        )
        .expect("stop ToggleEvent conversion when a state getter throws");
    assert_eq!(result, "type|composed|new|string|old");
}

#[test]
fn event_and_ui_subclass_dictionaries_convert_before_initializing_state() {
    let mut vm = new_storage_html_test_vm("https://event-dictionary-conversion.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/event-dictionary-conversion.js"
        ))
        .unwrap(),
        "true"
    );
}
