//! Run with cargo run --release -p moli-v8-test-util --example classic-script-cache -- [runs] [functions]
//! Each JSON line describes one compilation. Isolate/context creation and
//! printing are outside the measured sections. Only trusted bytes generated
//! from this exact workload in this process are ever sent back to V8.
use std::{fmt::Write, pin::pin, time::Instant};

use serde_json::json;
use v8::script_compiler::{self as compiler, CompileOptions, NoCacheReason, Source};

const URL: &str = "https://bundle.test/app.js";

fn bundle(count: usize) -> String {
    let mut source = String::from("(() => { const f = [");
    for i in 0..count {
        writeln!(source, "function f{i}(x){{return (x + {i}) | 0}},").unwrap();
    }
    source.push_str("]; return f.reduce((n, fn) => n + fn(1), 0); })()");
    source
}

fn sample(
    isolate: &mut v8::OwnedIsolate,
    run: usize,
    case: &str,
    code: &str,
    expected: usize,
    cached: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let scope = pin!(v8::HandleScope::new(isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let start = Instant::now();
    let text = v8::String::new(scope, code).unwrap();
    let name = v8::String::new(scope, URL).unwrap();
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
    let prepared = Instant::now();
    let (mut source, options) = match cached {
        Some(bytes) => (
            Source::new_with_cached_data(text, Some(&origin), v8::CachedData::new(bytes)),
            CompileOptions::ConsumeCodeCache,
        ),
        None => (
            Source::new(text, Some(&origin)),
            CompileOptions::NoCompileOptions,
        ),
    };
    let script = compiler::compile(scope, &mut source, options, NoCacheReason::NoReason).unwrap();
    let compiled = Instant::now();
    let value = script.run(scope).unwrap();
    let executed = Instant::now();
    let generated = (case == "produce").then(|| {
        script
            .get_unbound_script(scope)
            .create_code_cache()
            .unwrap()
            .to_vec()
    });
    let end = Instant::now();
    assert_eq!(value.number_value(scope).unwrap(), expected as f64);
    let details = source.get_compilation_details();
    let rejected = source.get_cached_data().map(|bytes| bytes.rejected());
    assert_ne!(rejected, Some(true));
    println!(
        "{}",
        json!({
            "run": run, "case": case, "source_bytes": code.len(),
            "cache_bytes": generated.as_deref().or(cached).map_or(0, <[u8]>::len),
            "prepare_us": (prepared - start).as_micros(), "compile_us": (compiled - prepared).as_micros(),
            "execute_us": (executed - compiled).as_micros(), "serialize_copy_us": (end - executed).as_micros(),
            "total_us": (end - start).as_micros(),
            "isolate_cache": format!("{:?}", details.in_memory_cache_result),
            "v8_foreground_us": details.foreground_time_in_microseconds,
            "v8_background_us": details.background_time_in_microseconds,
            "rejected": rejected,
        })
    );
    generated
}

fn main() {
    let mut args = std::env::args().skip(1);
    let runs = args.next().map_or(11, |s| s.parse::<usize>().unwrap());
    let count = args.next().map_or(5000, |s| s.parse::<usize>().unwrap());
    assert!(runs > 0 && (1..=50000).contains(&count));
    moli_v8_test_util::ensure_v8_with_flags_and_platform(
        Some("--harmony-import-attributes --js-source-phase-imports"),
        || v8::new_default_platform(0, false).make_shared(),
    );
    let code = bundle(count);
    let expected = count * (count + 1) / 2;
    for run in 0..runs {
        let bytes = {
            let mut isolate = v8::Isolate::new(Default::default());
            sample(&mut isolate, run, "produce", &code, expected, None).unwrap()
        };
        let mut cases = [("cold", None), ("consume", Some(bytes.as_slice()))];
        if run % 2 == 1 {
            cases.reverse();
        }
        for (case, input) in cases {
            let mut isolate = v8::Isolate::new(Default::default());
            sample(&mut isolate, run, case, &code, expected, input);
            if input.is_none() {
                sample(&mut isolate, run, "same-isolate", &code, expected, None);
            }
        }
    }
}

#[test]
fn cached_script_executes_in_a_fresh_isolate() {
    moli_v8_test_util::ensure_v8();
    let code = bundle(500);
    let bytes = {
        let mut isolate = v8::Isolate::new(Default::default());
        sample(&mut isolate, 0, "produce", &code, 125250, None).unwrap()
    };
    assert!(!bytes.is_empty());
    let mut isolate = v8::Isolate::new(Default::default());
    sample(&mut isolate, 0, "consume", &code, 125250, Some(&bytes));
}
