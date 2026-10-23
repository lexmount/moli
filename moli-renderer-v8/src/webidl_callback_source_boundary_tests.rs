//! Source-level closure guards for the Web IDL callback migration.
//!
//! These inventories are deliberately strict. A new raw V8 function root or
//! low-level V8 `Function::call` at a renderer boundary must fail here first,
//! then be classified by semantic owner. Updating a count merely to make the
//! test pass would defeat the guard; page-supplied Web IDL callbacks belong in
//! `moli-webidl-callback`.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
enum DirectCallOwner {
    /// Shared renderer adapter for a typed Web IDL callback.
    TypedWebIdlAdapter,
    /// Shared renderer entry point that owns native JavaScript nesting.
    JavaScriptEntryPoint,
    /// Promise capability or browser-created algorithm function.
    BrowserAlgorithm,
    /// Captured native intrinsic, DOM forwarding method, or compiled script.
    NativeForwardingOrScript,
}

#[derive(Clone, Copy, Debug)]
struct AllowedDirectCallFile {
    path: &'static str,
    matches: usize,
    owner: DirectCallOwner,
}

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

const DIRECT_V8_CALL_ALLOWLIST: &[AllowedDirectCallFile] = &[
    // Typed Web IDL callback adapters. API-specific owner/currentness and
    // completion policy remain outside the renderer-neutral callback crate.
    // The synchronous function adapter moved unchanged to moli-webapi::callbacks;
    // only the callback-interface adapter remains in this renderer inventory.
    allowed(
        "callback_invocation.rs",
        1,
        DirectCallOwner::TypedWebIdlAdapter,
    ),
    allowed(
        "context_bootstrap/navigation_handler_callbacks.rs",
        2,
        DirectCallOwner::TypedWebIdlAdapter,
    ),
    allowed(
        "context_bootstrap/trusted_types/policy_callbacks.rs",
        1,
        DirectCallOwner::TypedWebIdlAdapter,
    ),
    allowed(
        "context_bootstrap/view_transition_runtime/lifecycle.rs",
        1,
        DirectCallOwner::TypedWebIdlAdapter,
    ),
    // The shared callback executor checks exact Realm currentness and
    // enters the Web IDL relevant/incumbent contexts before normalizing the
    // Promise-returning execute callback. It owns no raw author-function root.
    allowed(
        "context_bootstrap/web_mcp/execution.rs",
        1,
        DirectCallOwner::TypedWebIdlAdapter,
    ),
    // Ordinary calls, including HTML-owned callbacks and script wrappers,
    // enter through the common JavaScript execution boundary.
    allowed(
        "script_execution.rs",
        1,
        DirectCallOwner::JavaScriptEntryPoint,
    ),
    // Browser-created functions, Promise capabilities, and algorithm steps.
    // Only native-marked algorithms use this direct call to propagate iterator
    // close errors. Author observers/teardowns still use typed Web IDL callbacks.
    allowed(
        "abort_signal_route.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "context_bootstrap/animation_runtime.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "context_bootstrap/history_runtime/traversal.rs",
        // Post-commit settlement invokes the intercepted result's then method.
        // Precommit adoption now uses PromiseResolver in the shared coordinator.
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "context_bootstrap/navigation_callbacks/navigation.rs",
        // Fulfillment paths share the realm-aware lifecycle settlement helper.
        7,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "context_bootstrap/navigation_lifecycle.rs",
        // Committed and deferred fulfillment share one realm-aware settlement
        // helper. The other two calls reject browser-owned Promise capabilities.
        3,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "context_bootstrap/navigation_result.rs",
        3,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "network_host/body_source.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "network_host/body_source/stream_consumer.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "network_host/fetch/bindings.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "network_host/fetch_surface.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    allowed(
        "worker/timer_callback.rs",
        1,
        DirectCallOwner::BrowserAlgorithm,
    ),
    // Captured native intrinsics, DOM/native forwarding, and compiled jobs.
    allowed(
        "context_bootstrap/constructors/document_nodes.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "context_bootstrap/constructors/dom_implementation.rs",
        3,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "context_bootstrap/constructors/elements.rs",
        6,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        // Native Location Proxy forwarding to captured intrinsics/generated setter.
        "context_bootstrap/location_runtime/access.rs",
        2,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    // SourceBufferList's native Proxy forwards [[Set]] to Reflect.set captured
    // before author script. Its private handler retains only that intrinsic;
    // this is native forwarding, not a page-supplied Web IDL callback.
    allowed(
        "context_bootstrap/media_source/source_buffer_list.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "context_bootstrap/web_storage/interceptors.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "context_bootstrap/window_events/console.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "module_runtime/wasm_synthetic.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "native_bridge/child_window_surface/webassembly_realm.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "native_bridge/context_host/child_events.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "native_bridge/document/attributes/named_node_map/handlers.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "native_bridge/document/css_state/accessors.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "native_bridge/element/activation/default_action.rs",
        // Drag data now uses private native readers, without forwarding to
        // an author-replaceable DataTransfer.getData method.
        2,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    allowed(
        "script_vm/frame_script_jobs.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    // Native collection forwarding moved unchanged to moli_webapi::webidl_iterator.
    allowed(
        "worker/global_scope/console.rs",
        1,
        DirectCallOwner::NativeForwardingOrScript,
    ),
    // XMLSerializer resolves native Node/Attr identity directly and no longer
    // needs permission to invoke observable DOM forwarding methods here.
];

const fn allowed(
    path: &'static str,
    matches: usize,
    owner: DirectCallOwner,
) -> AllowedDirectCallFile {
    AllowedDirectCallFile {
        path,
        matches,
        owner,
    }
}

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
fn direct_v8_call_inventory_is_frozen() {
    let actual = renderer_source_inventory(count_direct_v8_calls);
    let expected = DIRECT_V8_CALL_ALLOWLIST
        .iter()
        .map(|entry| (entry.path.to_owned(), entry.matches))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        actual,
        expected,
        "direct V8 Function::call inventory changed; expected owner classifications:\n{:#?}",
        DIRECT_V8_CALL_ALLOWLIST
            .iter()
            .map(|entry| (entry.path, entry.matches, entry.owner))
            .collect::<Vec<_>>()
    );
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
    let source = compact_source(source);
    source.matches(concat!(".run(", "scope")).count()
        + source.matches(concat!(".run(&", "scope")).count()
        + source.matches(concat!(".run(&mut", "scope")).count()
}

fn count_module_evaluations(source: &str) -> usize {
    let source = compact_source(source);
    source.matches(concat!(".evaluate(", "scope")).count()
        + source.matches(concat!(".evaluate(&", "scope")).count()
        + source.matches(concat!(".evaluate(&mut", "scope")).count()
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
    source.matches(concat!(".call(", "scope")).count()
        + source.matches(concat!(".call(&", "scope")).count()
        + source.matches(concat!(".call(&mut", "scope")).count()
}

#[test]
fn shared_webapi_callback_and_native_forwarding_inventory_is_frozen() {
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../moli-webapi/src");
    assert_eq!(
        source_inventory(&source_root, count_direct_v8_calls),
        BTreeMap::from([
            // The typed synchronous callback adapter delegates relevant/incumbent
            // context handling to the existing Web IDL callback kernel.
            ("callbacks.rs".to_owned(), 1),
            // Runtime-generated Highlight mapper; retains the native microtask policy.
            ("highlights/iterators.rs".to_owned(), 1),
            // The captured Highlight runtime initializer, formerly in the Renderer.
            ("highlights.rs".to_owned(), 1),
            // Streams' browser-owned read steps and algorithm calls moved with
            // their state. Web IDL stream callbacks still enter through the
            // embedder's typed callback executor.
            ("streams/adapter/read_request.rs".to_owned(), 2),
            ("streams/adapter/utils.rs".to_owned(), 4),
            // WebAssembly compatibility forwards to captured V8 functions
            // and chains the streaming algorithm's Promise steps.
            ("webassembly.rs".to_owned(), 11),
            // Captured Set/Map iterator creation at bootstrap and during live
            // iteration, plus intrinsic next forwarding. Author forEach calls
            // still use the typed Web IDL callback adapter above.
            ("webidl_iterator.rs".to_owned(), 6),
        ])
    );
    assert!(
        source_inventory(&source_root, count_raw_global_functions).is_empty(),
        "shared bindings must use typed callback tracing rather than raw V8 roots"
    );
}
