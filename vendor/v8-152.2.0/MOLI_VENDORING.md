This vendored `rusty_v8` tree is intentionally slimmed for Moli's default
prebuilt workflow.

Base:
- rusty_v8 crate version `152.2.0`
- V8 version `15.2.124.1`
- the Rust wrapper and public headers are vendored here

Kept:
- `build.rs`
- `Cargo.toml`
- `README.md`
- `src/`
- `gen/`
- `v8/include/`

Moli extensions:
- `build.rs` compiles Moli's small V8 C++ shims through
  `build_moli_v8_ext()`. Keep new Moli-owned C++ shims in separate
  `src/*_ext.cc` files instead of editing upstream `src/binding.cc` directly.
- Windows shims use `clang-cl`, matching V8's supported Windows compiler and
  the MSVC ABI of the prebuilt archive. V8's public headers use Clang builtins
  and cannot be compiled as C++ translation units by `cl.exe`.
- `src/object_template_ext.cc`, `src/object_ext.cc`, and
  `src/function_template_ext.cc` expose embedder APIs required by Moli's DOM
  and Web IDL bindings.
- `src/context_ext.cc` exposes global detachment and backup-incumbent-context
  support used by Moli's browsing-context lifecycle.
- `src/inspector_context_ext.cc` and `src/inspector_session_ext.cc` expose the
  inspector context/session operations required by Moli's CDP implementation.
- `src/inspector_client_ext.cc` exposes the Inspector deep serialization
  callback. Rust exchanges opaque pointers and V8 locals with the C++ bridge.
  The bridge matches Chromium's register return for Inspector-owned pointers
  when the local standard library uses an indirect return. The
  `inspector_deep_serialization` test exercises this with the linked archive.
- `src/module_ext.cc` exposes the synthetic-module export hook used to write
  V8's uninitialized binding sentinel for Wasm `v128` namespace cells.
- `src/wasm_ext.cc` exposes compile-time imports for JS string builtins and
  imported string constants. Calls without compile options stay on rusty_v8's
  native Rust/C ABI path; this avoids crossing the prebuilt-libc++/host-libstdc++
  `std::span` ABI boundary from the local C++ extension.
- `src/cpu_profiler_ext.cc` and `src/cpu_profiler.rs` expose the sampling
  profiler used by Moli diagnostics.

Version-specific corrections:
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
  `third_party/`, `tools/`, the rest of `v8/`, and crate-local tests/examples.

## Native constructor archive

The native HTML and Function constructor checks require
`patches/native-constructors.patch` on V8 commit
`c4ca1eccb90c5464d826b7713dc27178a53b0cfe` inside rusty_v8 commit
`2768994f664e8a6e3aba27503606c58339136e2a`. Build the archive and bindings
from the restored upstream source layout with the patch applied. Match the
target's pointer-compression mode and install the archive and its generated
bindings as a pair. The Moli loader accepts a pinned pair through
`RUSTY_V8_MIRROR` and `RUSTY_V8_MIRROR_TAG` or through explicit archive and
binding overrides with SHA-256 checks. The iOS and OHOS build scripts apply
the patch after checking both source commits.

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
libc++ headers. Refresh the version and source pins on rusty_v8 upgrades.

`serde_v8 0.320.0` depends on `deno_v8 0.3.0`, whose published manifest still
selects V8 150. The adjacent slim `vendor/deno_v8-0.3.0` patch changes only that
dependency constraint to V8 152 so serde_v8 and Moli share one V8 type universe.


## Bounded regular expressions

Moli adds `RegExp::new_with_backtrack_limit` and the `regexp_ext.cc` bridge to
V8's fallible `RegExp::NewWithBacktrackLimit` API. Zero and out-of-Smi-range
limits return `None` before entering V8; invalid syntax retains the pending
exception. `moli-v8-test-util/tests/regexp_bindings.rs` covers bounded rejection,
normal matches, invalid limits and invalid syntax. Keep this local bridge when
refreshing the vendored bindings.
