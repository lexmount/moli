use std::pin::pin;

use v8::script_compiler::{ScriptStreamInput, StreamingScript};

#[test]
fn streamed_classic_script_uses_the_linked_v8_archive() {
    moli_v8_test_util::ensure_v8();
    let mut isolate = v8::Isolate::new(v8::CreateParams::default());
    let input = ScriptStreamInput::default();
    // The isolate lives through the task's completion and final compilation.
    let mut script = unsafe { StreamingScript::start(&mut isolate, &input) }.unwrap();
    let worker = std::thread::spawn(move || {
        unsafe { script.run() };
        script
    });
    input.push(b"const answer = ");
    input.push(b"40 + 2; answer");
    input.finish();
    let script = worker.join().unwrap();

    let scope = pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let name = v8::String::new(scope, "streamed.js").unwrap();
    let origin = v8::ScriptOrigin::new(
        scope,
        name.into(),
        0,
        0,
        false,
        -1,
        None,
        false,
        false,
        false,
        None,
    );
    let source = v8::String::new(scope, "const answer = 40 + 2; answer").unwrap();
    assert!(input.is_complete("const answer = 40 + 2; answer".len()));
    let script = unsafe { script.compile(scope, source, &origin) }.unwrap();
    assert_eq!(script.run(scope).unwrap().int32_value(scope), Some(42));
}
