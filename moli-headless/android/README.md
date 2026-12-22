# Moli Headless for Android

The **Headless Android** workflow produces `moli-headless-android-arm64-v8a`
and `moli-headless-android-x86_64` artifacts for Android API 28 and newer.
Each ZIP contains a C header, a stripped shared library in
`jniLibs/<abi>/`, its shared C++ runtime when required, and SHA-256 checksums.

1. Unpack each artifact and run `sha256sum -c SHA256SUMS-<abi>`. Copy both
   ABI directories to `app/src/main/jniLibs/` and include
   `include/moli_headless.h` in the native binding. Use a single compatible
   `libc++_shared.so` per ABI in the APK.
2. Link the JNI bridge with `libmoli_headless.so` and check
   `moli_headless_abi_version()` against `MOLI_HEADLESS_ABI_VERSION` before use.
   The embedding app maps [the C API](../README.md) to Kotlin types and
   coroutine cancellation.
3. Declare `android.permission.INTERNET`. Pass an absolute path to the
   application's writable cache directory in `temporary_root`. The library
   creates a separate profile under this directory for each job and removes
   it when the browser closes.
4. Call `moli_headless_render(job, &request, sizeof request)` on a worker
   thread. Call `moli_headless_cancel` from the cancel handler, wait for the
   worker and copy all output before releasing the job.

## HTTPS trust

Load the library directly from Kotlin or Java before using the JNI bridge.
This lets Android call Moli's `JNI_OnLoad` even if your bridge also links
the library as a native dependency.

```kotlin
System.loadLibrary("moli_headless")
```

Leave `ca_bundle` NULL for the default Android trust anchors. On first use
a worker reads the default `X509TrustManager`'s accepted issuers. Moli
keeps the successful snapshot in memory for the process lifetime, so the
app does not have to export a PEM file. Restart the process to pick up
trust store changes. libcurl verifies the chain and hostname. This imports
CA certificates only. Domain-specific Android Network Security Config rules
and pinning are not applied by this integration.

A supplied `ca_bundle` PEM path takes precedence. An explicit `SSL_CERT_FILE`
or `SSL_CERT_DIR` also suppresses automatic discovery. Native processes
without a Java VM keep libcurl's defaults and can pass a CA file explicitly.

## Reproduce the libraries

Use Linux x86-64 with Git, Rustup, Python 3, curl, a C/C++ toolchain, libclang
21 and Android NDK r28c. Run from the repository root with the usual Moli
build prerequisites. Cargo fetches the matching V8 archive and Rust bindings
for each ABI.

```sh
sdkmanager "ndk;28.2.13676358"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
export LIBCLANG_PATH=/usr/lib/llvm-21/lib
rustup target add aarch64-linux-android x86_64-linux-android
for abi in arm64-v8a x86_64; do
    moli-headless/android/build.sh "$abi"
done
```

By default the build writes to `target/headless-android/dist`. Set
`MOLI_ANDROID_BUILD_DIR` to change the working directory. Both builds check
the ELF machine and 16 KiB segment alignment, then link the C smoke client.
CI additionally executes the client on an x86-64 emulator.
