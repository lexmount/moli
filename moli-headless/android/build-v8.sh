#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/env.sh"
prepare_v8_python "$work" "$(command -v python3)"
if [[ ! -d "$src/.git" ]]; then
    git clone --depth 1 --branch "v$v8_version" https://github.com/denoland/rusty_v8.git "$src"
fi
cd "$src"
[[ $(git rev-parse HEAD) == "$rusty_commit" ]]
git submodule update --init --recursive --depth 1 --jobs 8
[[ $(git -C v8 rev-parse HEAD) == "$v8_commit" ]]
# Standalone rusty_v8 omits the Android gclient checkouts and args file.
# Pull the two GN dependencies from this V8 revision's DEPS.
checkout_dependency() {
    local dir=third_party/$1 remote=$2 commit=$3
    if [[ ! -d "$dir/.git" ]]; then git init -q "$dir"; fi
    if ! git -C "$dir" cat-file -e "$commit^{commit}" 2>/dev/null; then
        git -C "$dir" fetch --depth 1 "https://chromium.googlesource.com/$remote.git" "$commit"
    fi
    git -C "$dir" checkout --detach "$commit"
}
checkout_dependency android_platform chromium/src/third_party/android_platform e3919359f2387399042d31401817db4a02d756ec
# Only these GN inputs from Catapult are used by the static V8 build.
catapult=https://chromium.googlesource.com/catapult/+/74513188f5cd39f9edb16236ea3a49ed5b3cb3c6
while read -r sha name; do
    dest=third_party/catapult/$name
    if ! echo "$sha  $dest" | sha256sum --status -c - 2>/dev/null; then
        mkdir -p "$(dirname "$dest")"
        curl -fsSL --retry 3 "$catapult/$name?format=TEXT" | base64 -d > "$dest"
        echo "$sha  $dest" | sha256sum -c -
    fi
done <<'GN'
abc894beb965d4ad1ebbbdb29a07589d5ca5f4df1422a66abe82b683c53b804c tracing/BUILD.gn
85a95a4b6ff6a67ae9ec3bbbcd55853126d945c4b5b9dfeb90d794147522332f tracing/trace_viewer.gni
c9041df38f9d8b2e7d4f67d2d502e1e00d93d2ff4265369279121c2bb8a5d78d third_party/vinn/BUILD.gn
GN
mkdir -p third_party/android_toolchain
ln -sfn "$ANDROID_NDK_HOME" third_party/android_toolchain/ndk
printf 'android_ndk_version = "28.2.13676358"\n' > build/config/gclient_args.gni
patch="$repo/moli-headless/android/external-ndk.patch"
if ! git apply --reverse --check "$patch" 2>/dev/null; then git apply "$patch"; fi
for name in binding.cc binding.hpp; do
    file="$repo/vendor/v8-$v8_version/src/$name"
    cmp -s "$file" "src/$name" || cp "$file" "src/$name"
done

# Use the same Chromium compiler for V8 and Moli's C++ extensions.
if [[ -z ${CLANG_BASE_PATH:-} ]]; then
    export CLANG_BASE_PATH="$work/clang-$v8_version"
    if [[ ! -x "$CLANG_BASE_PATH/bin/clang" ]]; then
        mkdir -p "$CLANG_BASE_PATH"
        curl -fsSL --retry 3 https://storage.googleapis.com/chromium-browser-clang/Linux_x64/clang-llvmorg-23-init-19482-g53d18800-1.tar.xz -o "$work/clang.tar.xz"
        echo "e22e06c05fe1657f48f988b15804b8226e691addb00abba5b984a5c99ac98c42  $work/clang.tar.xz" | sha256sum -c -
        tar -xJf "$work/clang.tar.xz" -C "$CLANG_BASE_PATH"
    fi
fi
export CARGO_TARGET_DIR="${MOLI_ANDROID_V8_TARGET_DIR:-$work/v8-target-$v8_version}" V8_FROM_SOURCE=1
export MOLI_ANDROID_CLANG_ARGS="--target=$target$api --sysroot=$tool/sysroot -resource-dir=$("$CLANG_BASE_PATH/bin/clang" -print-resource-dir)"
export GN_ARGS="v8_target_cpu=\"$cpu\" target_cpu=\"$cpu\" target_os=\"android\" default_min_sdk_version=$api android_ndk_api_level=$api symbol_level=0 v8_monolithic_for_shared_library=true"
cargo build --locked --release --target "$target"
gn="$CARGO_TARGET_DIR/$target/release/build/gn_out"
[[ -d "$gn" ]] || gn="$CARGO_TARGET_DIR/$target/release/gn_out"
grep -Fxq "target_cpu = \"$cpu\"" "$gn/args.gn"
grep -Fxq 'target_os = "android"' "$gn/args.gn"
mkdir -p "$v8"
cp "$gn/obj/librusty_v8.a" "$gn/src_binding.rs" "$gn/args.gn" "$v8/"
python3 - "$gn/project.json" > "$v8/cxx-defines.txt" <<'PY'
import json
import sys
with open(sys.argv[1]) as file:
    for d in json.load(file)['targets']['//:rusty_v8']['defines']:
        if d == 'NDEBUG' or d.startswith(('V8_', 'CPPGC_', '_LIBCPP_', '_LIBCXXABI_')):
            print(d)
PY
printf '%s\n' "$CLANG_BASE_PATH/bin/clang++" > "$v8/clangxx.path"
(cd src && sha256sum binding.cc binding.hpp) > "$v8/binding-source.sha256"
cd "$v8"
sha256sum librusty_v8.a src_binding.rs args.gn cxx-defines.txt binding-source.sha256 > SHA256SUMS
