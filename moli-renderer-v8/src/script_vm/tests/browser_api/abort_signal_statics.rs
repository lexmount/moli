use super::*;

#[test]
fn abort_signal_any_retains_the_first_reason_across_reentrant_source_abort() {
    let mut vm = new_parsed_test_vm(
        "https://abort-any-reentrant-reason.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const first = new AbortController();
  const second = new AbortController();
  const signal = AbortSignal.any([first.signal, second.signal, first.signal]);
  const reason = {};
  const log = [];
  signal.onabort = () => {
    log.push(signal.reason === reason);
    second.abort('late');
  };
  first.abort(reason);
  try { signal.throwIfAborted(); }
  catch (error) { log.push(error === reason); }
  return [log.join(), signal.reason === reason, second.signal.reason].join('|');
})()
"#,
        )
        .expect("retain the first reason across reentrant AbortSignal.any dispatch");
    assert_eq!(result, "true,true|true|late");
}

#[test]
fn abort_signal_static_factories_use_intrinsics_and_webidl_arguments() {
    let mut vm = new_parsed_test_vm(
        "https://abort-signal-statics.test/",
        "<!doctype html><body>",
    );
    let probe = include_str!("abort_signal_statics.js");
    let result = vm
        .eval(&format!(
            r#"{probe}
            JSON.stringify((() => {{
                const frame = document.body.appendChild(document.createElement('iframe'));
                try {{ return [abortSignalStaticsProbe(), abortSignalStaticsProbe(frame.contentWindow)]; }}
                finally {{ frame.remove(); }}
            }})())"#
        ))
        .unwrap();
    let rows: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    for row in rows.as_array().unwrap() {
        assert_eq!(row["failures"], serde_json::json!([]), "{row}");
        assert_eq!(row["scenarios"].as_array().unwrap().len(), 4);
    }
}
