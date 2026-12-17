# Moli Headless for iOS

The **Headless iOS** workflow builds `MoliHeadless.xcframework.zip` for arm64
iPhone and iPad devices and the arm64 iOS Simulator on Apple Silicon. Each
slice is a static library targeting iOS 14 or newer. Both use the same
jitless V8 configuration with the Wasm interpreter enabled.

Download the `moli-headless-ios` artifact, verify `shasum -a 256 -c SHA256SUMS`
and unpack the inner archive. Add `MoliHeadless.xcframework` to the app
target, link it and select **Do Not Embed**. The module name is
`MoliHeadless`. A C or Kotlin/Native binding can use `moli_headless.h` from
the selected slice. For consumers that ignore module autolinking, pass the
matching `device-linker-flags.txt` or `simulator-linker-flags.txt` contents
to the final linker. Link only one copy of Moli and V8 into the process.

Generate bindings from the header in the XCFramework and check
`moli_headless_abi_version()` against `MOLI_HEADLESS_ABI_VERSION` before use.
Call `moli_headless_render` off the UI thread with the job, request pointer
and byte size of `MoliHeadlessRequest`. Pass your app's writable Caches
directory in `temporary_root`. The library creates a separate profile for
each job and removes it when the browser closes. Configure a PEM trust
bundle when needed. See the [C API guide](../README.md) for cancellation,
lifetime and header handling.

## Build locally

Use an Apple Silicon Mac with Xcode, Git, Python 3, Rustup and curl. Select a
full Xcode installation with `xcode-select`. From the repository root, run

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
export MOLI_IOS_BUILD_DIR="$PWD/target/headless-ios"
for platform in device simulator; do
    client/molio-ios/build-v8.sh "$platform"
    moli-headless/ios/build-slice.sh "$platform"
done
moli-headless/ios/package.sh
```

The V8 builder checks the GN configuration and Mach-O platform for each
slice. Packaging validates the XCFramework manifest and links the example
C client with each SDK. The ZIP and checksum are in
`$MOLI_IOS_BUILD_DIR/dist`. CI also runs the client on a booted simulator.
A physical-device application needs its own code signing and runtime test.
