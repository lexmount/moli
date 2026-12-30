# Molio GPUI-CE surface experiment

This is an independent API 26 ARM64 emulator application, `com.lexmount.molio.gpuiprobe`.
The normal signed ArkUI build and its profile are unaffected.

From the Moli checkout on a Mac configured for the normal OHOS build, with
DevEco Studio, Git, Python 3 and the OHOS Rust target installed, run

```sh
bash client/molio-ohos/gpui/build.sh
hdc -t 127.0.0.1:5557 install -r target/molio-gpui/Molio-GPUI-emulator.hap
hdc -t 127.0.0.1:5557 shell aa start -a EntryAbility -b com.lexmount.molio.gpuiprobe
```

Use the actual emulator ID from `hdc list targets`. The HAP is unsigned.
Set `REUSE_ENGINE=1` for UI-only iterations after building the ARM64
release archive. Set `OHOS_DEVICE_TYPE=desktop` for a desktop build.
Do not install this package over the regular browser.

The standalone Cargo manifest and lockfile pin the OHOS backend and platform
to [Lexmount GPUI-CE](https://github.com/lexmount/gpui-ce/commit/58839dc2d371b1a1031525dde7005b2a54c4ef14).
Desktop Molio keeps its existing GPUI-CE revision. Both compile the same
address bar, chrome, edit commands, palette and icons from client/molio/src.
Only the ArkTS NativeAbility and DefaultXComponent host comes from
[gpui-ohos](https://github.com/ohos-rs/gpui-ohos/tree/df3cc81c5b741452ba707a8777ba73712ec8efb6/example/ohos).
The script extracts it into a temporary directory under the Cargo target
directory. Signing material stays outside the project.

The browser engine runs through the existing molio_browser C ABI in its
own shared library. A worker waits for new frame generations. GPUI
checks state at 33 ms intervals and copies changed BGRA frames into
RenderImage. The example uses logical pixels with DPR 1. This is a
functional baseline, not a zero-copy renderer.

Smoke test on Mate 90 Pro API 26 emulator: open example.com in the address
field, scroll down, follow Learn more, open and close a second tab, then
go back. The first tab should show example.com again.

Still separate from desktop: tab and navigation event wiring, page input,
and window lifecycle. Missing desktop menus, downloads UI, form IME,
DevTools and multi-window support. Device signing, scaling and multi-window lifecycle still need testing
with each new backend revision.
