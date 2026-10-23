//! Raw function roots still need an explicit semantic owner. Host calls,
//! constructions and Promise reactions must enter through moli-v8-util.
//! Script and module entry also own renderer microtask policy.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const RAW_GLOBAL_FUNCTION_ALLOWLIST: &[(&str, usize)] = &[
    // WebMCP retains native registration/invocation abort algorithms here.
    // Page-supplied execute functions use WindowWebIdlCallbackFunction instead.
    ("context_bootstrap/web_mcp/state.rs", 1),
    // The connection owns this browser-created abort algorithm only during
    // its handshake. AbortSignal stores a weak handle; retirement drops the
    // connection root. This never retains a page-supplied callback.
    ("context_bootstrap/websocket/abort.rs", 1),
    // Shared strong/weak handle representation for browser-created abort
    // algorithms. The Window and worker stores still own these handles;
    // page-supplied abort listeners remain in the typed EventTarget registry.
    ("abort_signal_route.rs", 1),
    ("custom_elements/construction.rs", 1),
    ("custom_elements/definition.rs", 10),
    ("custom_elements/definition_callbacks.rs", 1),
    ("host/timers.rs", 1),
    // AbortSignal listeners and onabort now use the shared typed EventTarget
    // registry. These remaining roots own browser-created abort algorithms.
    // The shared abort algorithm type owns browser-created functions for
    // Window and Worker stores, queued tasks, and extracted dispatch batches.
    ("abort_signal_route.rs", 1),
    ("native_bridge/history_queue.rs", 3),
    ("script_vm/frame_script_jobs.rs", 3),
    ("worker/timer_callback.rs", 1),
];

#[test]
fn raw_global_function_inventory_is_frozen() {
    let actual = renderer_source_inventory(count_raw_global_functions);
    let expected = RAW_GLOBAL_FUNCTION_ALLOWLIST
        .iter()
        .map(|(path, matches)| ((*path).to_owned(), *matches))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        actual, expected,
        "raw V8 function-root inventory changed; classify the semantic owner instead of extending \
         the allowlist for a page-supplied Web IDL callback"
    );
}

#[test]
fn renderer_and_bindings_use_checked_js_entry_points() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for package in [
        "moli-renderer-v8",
        "moli-webapi",
        "moli-webapi-declare",
        "moli-webidl",
    ] {
        let source = root.join("..").join(package).join("src");
        let direct = source_inventory(&source, count_direct_v8_calls);
        assert!(
            direct.is_empty(),
            "use moli_v8_util::js in {package}: {direct:#?}"
        );
    }
}

#[test]
fn renderer_checks_the_execution_owner_even_when_v8_clears_its_flag() {
    let mut raw = renderer_source_inventory(|source| {
        compact_source(source)
            .matches(".is_execution_terminating(")
            .count()
    });
    // Tests inspect the isolate directly to distinguish a reusable isolate
    // from an interrupted Page that must still refuse further execution.
    raw.retain(|path, _| !path.contains("tests/") && !path.ends_with("tests.rs"));
    assert!(
        raw.is_empty(),
        "consult the owner through moli_v8_util::js instead of V8 alone: {raw:#?}"
    );
}

#[test]
fn streams_leave_termination_policy_to_the_bindings() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for source in [
        root.join("src/context_bootstrap/streams"),
        root.join("../moli-webapi/src/streams"),
    ] {
        let direct = source_inventory(&source, count_stream_termination_checks);
        assert!(
            direct.is_empty(),
            "propagate JS failures with ? and handle ordinary exceptions with js::catch: {direct:#?}"
        );
        // Only the shared invariant check may consult the owner before
        // asserting a required internal value.
        for (path, count) in source_inventory(&source, |text| {
            compact_source(text).matches("js::check(").count()
        }) {
            assert_eq!((path.as_str(), count), ("adapter/utils.rs", 1));
        }
        let module = fs::read_to_string(source.with_extension("rs")).unwrap();
        assert_eq!(count_stream_termination_checks(&module), 0);
    }
}

fn count_stream_termination_checks(source: &str) -> usize {
    let source = compact_source(source);
    let production = source.split("#[cfg(test)]modtests{").next().unwrap();
    [
        "::Terminated",
        ".is_execution_terminating(",
        ".has_terminated(",
        ".terminate_execution(",
        ".cancel_terminate_execution(",
        "worker_termination_requested(",
        "js::is_stopping(",
        "js::propagate_termination(",
    ]
    .iter()
    .map(|needle| production.matches(needle).count())
    .sum()
}

#[test]
fn script_and_module_execution_use_the_shared_entry_points() {
    let expected = BTreeMap::from([("script_execution.rs".to_owned(), 1)]);
    assert_eq!(
        renderer_source_inventory(count_script_runs),
        expected,
        "execute compiled scripts through script_execution::execute_compiled_script"
    );
    assert_eq!(
        renderer_source_inventory(count_module_evaluations),
        expected,
        "evaluate modules through script_execution::evaluate_module"
    );
    assert!(
        renderer_source_inventory(count_microtask_scopes).is_empty(),
        "renderer execution must use moli_v8_util::with_microtasks_scope"
    );
    assert_eq!(
        renderer_source_inventory(count_shared_microtask_boundaries),
        expected,
        "the shared script entry point must own the renderer microtask boundary"
    );
}

fn count_script_runs(source: &str) -> usize {
    compact_source(source).matches("pending::run(").count()
}

fn count_module_evaluations(source: &str) -> usize {
    compact_source(source).matches("pending::evaluate(").count()
}

fn count_microtask_scopes(source: &str) -> usize {
    compact_source(source)
        .matches(concat!("v8::MicrotasksScope::", "new("))
        .count()
}

fn count_shared_microtask_boundaries(source: &str) -> usize {
    compact_source(source)
        .matches(concat!("moli_v8_util::", "with_microtasks_scope("))
        .count()
}

fn renderer_source_inventory(count: fn(&str) -> usize) -> BTreeMap<String, usize> {
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    source_inventory(&source_root, count)
}

fn source_inventory(source_root: &Path, count: fn(&str) -> usize) -> BTreeMap<String, usize> {
    let mut sources = Vec::new();
    collect_rust_sources(source_root, source_root, &mut sources);
    sources
        .into_iter()
        .filter_map(|(path, source)| {
            let matches = count(&source);
            (matches > 0).then_some((path, matches))
        })
        .collect()
}

fn collect_rust_sources(source_root: &Path, directory: &Path, sources: &mut Vec<(String, String)>) {
    let mut entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", directory.display()))
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|error| panic!("failed to enumerate {}: {error}", directory.display()));
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(source_root, &path, sources);
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
            continue;
        }
        let relative = path
            .strip_prefix(source_root)
            .expect("renderer source must remain below its source root");
        if relative == Path::new("webidl_callback_source_boundary_tests.rs") {
            continue;
        }
        let relative = relative.to_string_lossy().replace('\\', "/");
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
        sources.push((relative, source));
    }
}

fn compact_source(source: &str) -> String {
    source
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

fn count_raw_global_functions(source: &str) -> usize {
    let source = compact_source(source);
    source.matches(concat!("Global<", "v8::Function>")).count()
        + source.matches(concat!("Global<", "Function>")).count()
}

fn count_direct_v8_calls(source: &str) -> usize {
    let source = compact_source(source);
    let checkpoints = source
        .matches("scope.perform_microtask_checkpoint(")
        .count();
    checkpoints
        + ["scope", "&scope", "&mutscope"]
            .into_iter()
            .map(|scope| {
                // A single argument to new_instance is ObjectTemplate allocation.
                let constructors = source.matches(&format!(".new_instance({scope},")).count();
                // Rust also has unrelated resolve/reject methods. Match V8
                // capability receivers, including e.g. finished_resolver.
                let settlements = ["resolve", "reject"]
                    .into_iter()
                    .map(|method| {
                        source
                            .matches(&format!("resolver.{method}({scope},"))
                            .count()
                    })
                    .sum::<usize>();
                constructors
                    + settlements
                    + ["call", "then", "then2", "run", "evaluate"]
                        .into_iter()
                        .map(|method| source.matches(&format!(".{method}({scope}")).count())
                        .sum::<usize>()
            })
            .sum::<usize>()
}

#[test]
fn shared_webapi_uses_typed_function_roots() {
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../moli-webapi/src");
    assert!(
        source_inventory(&source_root, count_raw_global_functions).is_empty(),
        "shared bindings must use typed callback tracing rather than raw V8 roots"
    );
}
