# Molio engine for HarmonyOS

`molio-ohos` is the native engine adapter for an ARM64 HarmonyOS host app.
It runs Moli's viewport pages in-process and exposes browser commands, state,
and BGRA frames through [the C interface](include/molio_browser.h). The host
app owns the surface, system input method and file picker.

At startup the engine reads `navigator.maxTouchPoints` from
[`OH_Input_QueryMaxTouchPoints`](https://developer.huawei.com/consumer/en/doc/harmonyos-references/capi-oh-input-manager-h/)
on API 20 and later. It reports zero if the API is unavailable or the system
cannot determine the contact limit.

Install the DevEco native SDK and build the adapter from the repository root.
Cargo downloads the ARM64 archive and bindings from
[`moli_v8`](https://github.com/lexmount/moli_v8/releases). OHOS runs V8 with
`--jitless --wasm-jitless` and uses the pointer-compressed DrumBrake interpreter.

```sh
rustup target add aarch64-unknown-linux-ohos
./scripts/build-ohos-arm64.sh --manifest-path client/molio-ohos/Cargo.toml
```

Set `OHOS_SDK_NATIVE` if the SDK is outside the script's default DevEco Studio
location. Link `target/aarch64-unknown-linux-ohos/release/libmolio_ohos.a` from
the repository root into the host app's native library. The host can send
commands defined in [`src/model.rs`](src/model.rs) and poll state and frames
with the most recent revision or generation it has seen. Pass an app-private
writable directory for cookies, storage, sessions and downloaded files.

See the [GPUI-CE build instructions](gpui/README.md) for the optional XComponent host.

## Device build and browser identity

Run `bash client/molio-ohos/app/build-device.sh` on the configured Mac. The script uses
a temporary copy of the signed DevEco project at `~/DevEcoStudioProjects/MyApplication2`
(override with `MOLIO_TEMPLATE`). It expects the default entry module layout, installed
OHPM dependencies, and a debug profile for `com.lexmount.molio.ohos`. It packages the
native libraries with Hvigor and substitutes the compiled ArkUI modules before packaging.
The template itself remains unchanged. Running the unmodified template in DevEco
would install the sample UI with the same bundle ID.

The output is `~/Library/OpenHarmony/7.0/moli/browser/Molio-lexmount-debug.hap`.
To install and launch as well, set `HDC_TARGET` to the authorized USB device ID.
The script verifies the signature and compares the packaged bytecode to the compiled input.

The menu under **Settings → User agent** offers Automatic, Desktop and Mobile.
Automatic reads `OH_GetDeviceType` before opening a tab. PC and 2-in-1 devices
use the desktop browser profile. Phones and tablets use the Android mobile profile.
Changing the effective identity recreates the browser and restores URLs, tab order,
selection and zoom. Unsaved page state and back/forward stacks are lost. The choice
is stored in the existing session file. Existing sessions without a choice use Automatic.
The toolbar, tab strip and new-tab layout follow the desktop client in both modes.

Run `node --test client/molio-ohos/app/desktop.test.mjs` for host-side interaction checks.
