#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"
target=aarch64-unknown-linux-ohos
sdk="${OHOS_SDK_NATIVE:-/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony/native}"
if [[ ! -x "$sdk/llvm/bin/$target-clang" || ! -d "$sdk/sysroot" ]]; then
    echo 'Set OHOS_SDK_NATIVE to the DevEco/OpenHarmony native SDK directory.' >&2
    exit 1
fi
sdk="$(cd "$sdk" && pwd)"

export OHOS_SDK_NATIVE="$sdk"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER="$sdk/llvm/bin/$target-clang"
export CC_aarch64_unknown_linux_ohos="$sdk/llvm/bin/$target-clang"
export CXX_aarch64_unknown_linux_ohos="$sdk/llvm/bin/$target-clang++"
export AR_aarch64_unknown_linux_ohos="$sdk/llvm/bin/llvm-ar"
export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_ohos="--sysroot=\"$sdk/sysroot\" -D__MUSL__"

export V8_FROM_SOURCE=0 V8_FORCE_DEBUG=0 RUSTY_V8_SKIP_DOWNLOAD=0

if [[ "${1:-}" == "--manifest-path" ]]; then
    cargo build --locked --release --target "$target" "$@"
else
    cargo build --locked --release -p moli --target "$target" "$@"
fi
