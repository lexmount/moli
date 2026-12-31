#!/bin/bash
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$src/../../.." && pwd)
cd "$root"
pin=df3cc81c5b741452ba707a8777ba73712ec8efb6
out="${CARGO_TARGET_DIR:-$root/target}"
mkdir -p "$out"
export CARGO_TARGET_DIR=$(cd "$out" && pwd)
work="$CARGO_TARGET_DIR/mol-gpui-$pin"
if [[ ! -d "$work/.git" ]]; then
  git init -q "$work"
  git -C "$work" fetch --depth 1 https://github.com/ohos-rs/gpui-ohos.git "$pin"
  git -C "$work" checkout --detach FETCH_HEAD
fi
[[ $(git -C "$work" rev-parse HEAD) == "$pin" ]]
source "$HOME/Library/OpenHarmony/7.0/env.sh"
export RUSTUP_TOOLCHAIN=$(rustup show active-toolchain | awk '{print $1}')
target=aarch64-unknown-linux-ohos
sdk=$OHOS_SDK_NATIVE
export OHOS_NDK_HOME="$OHOS_SDK_HOME"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER="$sdk/llvm/bin/$target-clang"
export CC_aarch64_unknown_linux_ohos="$sdk/llvm/bin/$target-clang"
export CXX_aarch64_unknown_linux_ohos="$sdk/llvm/bin/$target-clang++"
export AR_aarch64_unknown_linux_ohos="$sdk/llvm/bin/llvm-ar"
export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_ohos="--sysroot=\"$sdk/sysroot\" -D__MUSL__"
export CARGO_PROFILE_DEV_DEBUG=0
if [[ ${REUSE_ENGINE:-0} != 1 ]]; then
  ./scripts/build-ohos-arm64.sh --manifest-path client/molio-ohos/Cargo.toml \
    --config 'profile.release.package.moli-renderer-v8.codegen-units=16'
fi
# Only reuse the pinned ArkTS host. Keep generated files away from the checkout.
stage=$(mktemp -d "$CARGO_TARGET_DIR/mol-host.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
git -C "$work" archive "$pin" example/ohos | tar -x -C "$stage"
cd "$stage/example"
lib="$PWD/ohos/entry/libs/arm64-v8a"
mkdir -p "$lib"
echo '{ global: molio_browser_*; local: *; };' > engine.map
lld="$(dirname "$(rustc --print target-libdir)")/bin/gcc-ld/ld.lld"
"$CC_aarch64_unknown_linux_ohos" --ld-path="$lld" \
    -Wl,-mllvm,-import-instr-limit=20 \
    -shared -Wl,-u,molio_browser_open,-u,molio_browser_send,-u,molio_browser_close,-u,molio_browser_state,-u,molio_browser_wait_frame,-u,molio_browser_frame,--version-script=engine.map,--gc-sections,-z,defs,-soname,libmolio_engine.so -s "$CARGO_TARGET_DIR/$target/release/libmolio_ohos.a" -ldl -lm -lc++ -lz -lohinput -ldeviceinfo_ndk.z -o "$lib/libmolio_engine.so"
MOLIO_ENGINE_DIR="$lib" cargo build --locked --manifest-path "$src/Cargo.toml" --target "$target"
bash "$src/package.sh" "$stage"
dest="$CARGO_TARGET_DIR/molio-gpui"
mkdir -p "$dest"
cp ohos/entry/build/default/outputs/default/entry-default-unsigned.hap "$dest/Molio-GPUI-emulator.hap"
echo "$dest/Molio-GPUI-emulator.hap"
