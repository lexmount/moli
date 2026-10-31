This vendored `rusty_v8` tree is intentionally slimmed for Moli's default
prebuilt workflow.

Base:
- rusty_v8 crate version [158.1.0](https://github.com/denoland/rusty_v8/releases/tag/v158.1.0)
- V8 version `15.8.62.23`
- the Rust wrapper and public headers are vendored here, while the default
  build links the matching upstream prebuilt archive

Kept:
- `build.rs`
- `Cargo.toml`
- `README.md`
- `src/`
- `gen/`
- `tools/download_file.py` (unchanged from the `v158.1.0` upstream tag; the
  prebuilt build path invokes this standard-library Python downloader)
- `v8/include/`

Moli extensions:
- `build.rs` compiles Moli's small V8 C++ shims through
  `build_moli_v8_ext()`. Keep new Moli-owned C++ shims in separate
  `src/*_ext.cc` files instead of editing upstream `src/binding.cc` directly.
- Windows shims use `clang-cl`, matching V8's supported Windows compiler and
  the MSVC ABI of the prebuilt archive. V8's public headers use Clang builtins
  and cannot be compiled as C++ translation units by `cl.exe`.
- `src/object_template_ext.cc` exposes the template access checks and lazy
  property side-effect options used by the DOM bindings. Object native data
  properties use upstream's `SetAccessor` bridge to V8's setter V2 API.
- `src/context_ext.cc` exposes backup-incumbent-context scopes, cached getter
  templates and receiver access checks. Global detachment and context disposal
  use the upstream bindings.
- `src/function_ext.cc` exposes bound-function targets so Moli can resolve the
  function realm through mixed bound-function and Proxy chains.
- `src/inspector_context_ext.cc` and `src/inspector_session_ext.cc` expose the
  inspector context/session operations required by Moli's CDP implementation.
  Keep the session state vector opaque. The archive's CRDTP helpers own its
  storage and copy out the CBOR bytes. Chromium libc++ and the host standard
  library can use different vector layouts.
- `src/inspector_client_ext.cc` exposes the Inspector deep serialization and
  command line API callbacks. Rust exchanges opaque pointers and V8 locals
  with the C++ bridge.
  The bridge matches Chromium's register return for Inspector-owned pointers
  when the local standard library uses an indirect return. The
  `inspector_deep_serialization` test exercises this with the linked archive.
- `src/module_ext.cc` exposes the synthetic-module export hook used to write
  V8's uninitialized binding sentinel for Wasm `v128` namespace cells. Check
  `RootIndex::kTdzHoleValue` in the pinned V8 `src/roots/roots.h` at each
  upgrade. The archive must keep the default `v8_enable_tdz_hole=true`.
- `src/wasm_ext.cc` exposes compile-time imports for JS string builtins and
  imported string constants. Calls without compile options stay on rusty_v8's
  native Rust/C ABI path; this avoids crossing the prebuilt-libc++/host-libstdc++
  `std::span` ABI boundary from the local C++ extension.
- `src/cpu_profiler_ext.cc` and `src/cpu_profiler.rs` expose the sampling
  profiler used by Moli diagnostics.
- `src/shared_array_buffer_ext.cc` exposes V8's native per-Context
  SharedArrayBuffer constructor policy and conditional feature installation.

Version-specific corrections:
- The iOS and OHOS source builds apply `patches/arm64-drumbrake-flags.patch`
  to the pinned V8 submodule. Drop this ARM64 backport of
  [V8 d1204af11b95](https://github.com/v8/v8/commit/d1204af11b954751db6279725b5db526cd3ccb04)
  when the interpreter uses `SharedFunctionInfo::Flags` for the JS receiver check.
- `patches/drumbrake-managed-handles.patch` backports the interpreter sources
  from [V8 c8b709085e21](https://github.com/v8/v8/commit/c8b709085e21e905a5d24a133e0591271b0231ca).
  It keeps the interpreter alive across calls that can trigger GC and updates
  the remaining `raw()` and `TrustedCast` calls for the 15.8 APIs.
- `src/module.rs` requires a `Promise` from synthetic module evaluation steps
  on both callback ABIs. This matches `v8-script.h` and catches invalid return
  types before V8's runtime check aborts the process.
- `src/function.rs` declares `v8::Function::GetName()` as returning `Value`,
  matching V8's public API. Declaring it as `String` is unsound for callable
  proxies and other non-string names.
- the snapshot path in `src/isolate.rs` drops isolate slots and guaranteed
  context-annex finalizers before disposing the isolate handle. This lets their
  `Weak` globals reset while V8 is live and prevents unserialized native-context
  handles from reaching `SnapshotCreator::CreateBlob()`.
- ordinary isolate teardown uses the same ordering before V8's final teardown
  GC. Weak handles also retain their callback data until V8's second pass has
  run, even when the guaranteed-finalizer map is being drained.
- ordinary isolate teardown and snapshot-creator teardown are covered by
  `context_annex_weak_handles_are_safe_during_isolate_teardown` and
  `snapshot_creator_cleans_up_context_annex_before_creating_blob` in
  `moli-renderer-v8/src/script_vm/document_isolate.rs`.

Removed from the upstream crate:
- GN/Ninja/Chromium source-build inputs such as `build/`, `buildtools/`,
  `third_party/`, the rest of `tools/` and `v8/`, and crate-local tests/examples.

Implications:
- default prebuilt linking remains supported
- `V8_FROM_SOURCE=1` is supported only after restoring the full upstream
  source-build layout; the slim tree fails early and lists the missing inputs

OHOS runs V8 with `--jitless --wasm-jitless`. DrumBrake requires a V8 archive
built with pointer compression. On Linux, install the
`aarch64-unknown-linux-musl` Rust target and the rusty_v8 build tools, set
`RUSTY_V8_MUSL_SYSROOT` to an ARM64 musl sysroot, and run
`scripts/build-ohos-v8-arm64.sh` from the repository root to build the pinned
archive and its Rust bindings. The script writes them to
`target/ohos-v8/artifacts`. Set `MOLI_OHOS_V8_ARTIFACTS` to use the artifacts
from another build machine.

For the OHOS build, add the `aarch64-unknown-linux-ohos` Rust target and run
`scripts/build-ohos-arm64.sh` from the repository root. Set
`OHOS_SDK_NATIVE` if the DevEco native SDK is installed somewhere other than
the default macOS app path. Set `MOLI_OHOS_V8_CXX` to select a recent Clang++
for the V8 bridges.

The script verifies the archive and matching bindings and pins the Chromium
libc++ headers. Refresh the shared source pins in `scripts/v8-version.sh` for
Linux ARMv7, Android, iOS and OHOS when upgrading the workspace dependency. Update both
Inspector schemas as described in `moli-protocol-cdp/protocol/README.md`.

`serde_v8 0.323.0` uses published `deno_v8 0.6.0`, which accepts V8 158.
Run `cargo tree --locked -i v8` to verify both resolve to this fork.

## Bounded regular expressions

Moli uses upstream's `RegExp::new_with_backtrack_limit` binding and the linked
archive's `RegExp::max_backtrack_limit()`. The Rust wrapper returns `None`
for zero or out-of-range limits and preserves the pending exception for
invalid syntax. `moli-v8-test-util/tests/regexp_bindings.rs` covers these
cases with and without pointer compression.
