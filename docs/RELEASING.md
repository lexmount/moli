# Releasing Moli

The release workflow publishes the following seven archives with stable names.

| System | Rust target | Archive |
| --- | --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-gnu` | `moli-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | `moli-aarch64-unknown-linux-gnu.tar.gz` |
| Linux ARMv7 hard-float | `armv7-unknown-linux-gnueabihf` | `moli-armv7-unknown-linux-gnueabihf.tar.gz` |
| macOS Intel | `x86_64-apple-darwin` | `moli-x86_64-apple-darwin.tar.gz` |
| macOS Apple Silicon | `aarch64-apple-darwin` | `moli-aarch64-apple-darwin.tar.gz` |
| Windows x86_64 | `x86_64-pc-windows-msvc` | `moli-x86_64-pc-windows-msvc.zip` |
| Windows ARM64 | `aarch64-pc-windows-msvc` | `moli-aarch64-pc-windows-msvc.zip` |

Every archive contains the `moli` executable, project licenses, README,
version marker, and third-party license notices. The workflow also publishes
`moli-installer.sh` and `moli-installer.ps1`. Skills are maintained separately
in the repository and are not included in release assets.

Stable names are intentional: the latest non-prerelease asset is always
available at
`https://github.com/lexmount/moli/releases/latest/download/<asset-name>`.
The installers use those URLs, select the archive for the current platform,
and install the executable.

The Linux ARMv7 archive targets GNU armhf systems with NEON. An x86_64 runner
cross-builds it using Debian Bookworm armhf libraries. The workflow runs the
packaged executable under QEMU with a Cortex-A7 CPU. The other targets build
on native runners.

The pinned [Moli V8 fork](https://github.com/lexmount/moli_v8/blob/moli-158.1.0/MOLI.md)
publishes the V8 archives and matching bindings separately. When upgrading,
publish the new fork release before updating the Git revision in `Cargo.toml`
and `Cargo.lock`. For offline builds, point `RUSTY_V8_ARCHIVE` at a directory
with the selected release archive, its Rust binding and `SHA256SUMS`.

`moli-v8-init` selects the pointer-compressed V8 archive and bindings on
every x86_64 and ARM64 release target, including Android, iOS and OHOS.
ARMv7 uses native 32-bit pointers and the archive without a `_ptrcomp` suffix.

The packager strips a staging copy and loads `.cargo/release.toml` to omit
optional unwind tables for Rust crates built for GNU/Linux x86_64 and ARM64.
Native backtraces through functions that omit these tables can be shorter.

Because stripping invalidates a Mach-O signature, macOS staging
binaries are ad-hoc signed again and verified before packaging. They are not
Developer ID signed or notarized. Windows executables are not Authenticode
signed.

The seven desktop builds use PartitionAlloc with thread caches. GNU/Linux
(including ARMv7) interposes on malloc. macOS installs a default malloc zone.
Windows builds use the static release CRT, the UCRT shim and a Rust global
allocator that calls the same shim directly. The CLI and Molio acquire
the cache before starting worker threads. The release workflow requires
successful activation with `MOLI_PA_THREAD_CACHE=1` during the packaged
startup check. Set it to `0` for a standalone comparison without caching.

iOS, Android and OHOS use the same ThinLTO binding configuration and retain
their previous allocators. No mobile app or SDK starts a PA thread cache.

Release builds use one code-generation unit. The release workflow and the CI
release-regression binaries both invoke Cargo with `--release`, so they consume
the same production profile. Normal development and unit-test builds retain
their separate profiles and parallel code generation.

The development and release profiles use `panic = "abort"`. A Rust panic
terminates the process in those binaries. Cargo's test harness uses unwinding
for tests that assert on panics.

## Prepare the release

1. Update `version` in `moli/Cargo.toml` and refresh `Cargo.lock`.
2. Commit and push those changes to the ref that should be released.
3. Optionally build the package for your current operating system locally.

   Linux or macOS:

   ```bash
   python3 scripts/release.py --version 0.1.1
   ```

   Windows PowerShell:

   ```powershell
   python scripts/release.py --version 0.1.1
   ```

   Artifacts are written to `dist/`. The packager rejects a version that does
   not match `moli/Cargo.toml`, checks the native Rust target, strips the staged
   executable, and verifies the packaged binary's reported version.

## Trigger GitHub Release

1. Open **Actions** in GitHub and choose the **Release** workflow.
2. Select **Run workflow** and choose the Git ref containing the release.
3. Enter the version (with or without a leading `v`).
4. Choose whether the release should be a prerelease or a draft, then run it.

The workflow validates the selected commit, builds all seven artifacts in
parallel, verifies the expected archives, creates the corresponding `vX.Y.Z`
tag, generates release notes, and uploads seven archives and two installers.
A build failure, manifest version mismatch, or existing tag blocks publishing.
A published, non-prerelease release is explicitly marked as the latest
release so the stable installer URLs switch to it immediately.
