use super::*;

#[test]
fn timer_nesting_resets_inside_callback_microtask_checkpoint() {
    let mut vm = new_storage_test_vm("https://timer-nesting.test/");
    vm.eval(
        "globalThis.fired = 0; function step() { ++fired; queueMicrotask(() => setTimeout(step, 0)); } setTimeout(step, 0)",
    )
    .unwrap();
    run_first_six_callbacks(&mut vm);
    assert_eq!(
        vm.document_runtime.take_next_timeout_delay_for_test(),
        Some(0)
    );
}

#[test]
fn timer_microtask_timeout_keeps_requested_delay_after_a_nested_callback() {
    for schedule in [
        "queueMicrotask",
        "callback => Promise.resolve().then(callback)",
    ] {
        let mut vm = new_storage_test_vm("https://timer-microtask.test/");
        vm.eval(&format!(
            r#"
globalThis.fired = 0;
const scheduleMicrotask = {schedule};
function step() {{
  if (++fired < 6) {{
    setTimeout(step, 0);
    return;
  }}
  setTimeout(() => {{}}, 1);
  scheduleMicrotask(() => setTimeout(() => {{}}, 1));
}}
setTimeout(step, 0);
"#,
        ))
        .unwrap();
        run_first_six_callbacks(&mut vm);
        let mut delays = [
            vm.document_runtime.take_next_timeout_delay_for_test(),
            vm.document_runtime.take_next_timeout_delay_for_test(),
        ];
        delays.sort();
        assert_eq!(delays, [Some(1), Some(4)], "{schedule}");
    }
}

#[test]
fn timer_microtask_timeout_does_not_reset_the_interval_rearm_level() {
    let mut vm = new_storage_test_vm("https://timer-microtask-interval.test/");
    vm.eval(
        r#"
globalThis.fired = 0;
setInterval(() => {
  if (++fired === 6) queueMicrotask(() => setTimeout(() => {}, 1));
}, 0);
"#,
    )
    .unwrap();
    run_first_six_callbacks(&mut vm);
    let mut delays = [
        vm.document_runtime.take_next_timeout_delay_for_test(),
        vm.document_runtime.take_next_timeout_delay_for_test(),
    ];
    delays.sort();
    assert_eq!(delays, [Some(1), Some(4)]);
}

fn run_first_six_callbacks(vm: &mut ScriptVm) {
    for _ in 0..6 {
        vm.promote_due_timeouts(std::time::Instant::now() + std::time::Duration::from_secs(1));
        assert!(
            vm.run_next_timeout_for_test()
                .expect("timer callback should run")
                .consumed_ready_timer()
        );
    }
    assert_eq!(vm.eval("fired").unwrap(), "6");
}
