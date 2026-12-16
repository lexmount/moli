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
checkout_dependency android_platform chromium/src/third_party/android_platform a2902d9644d9e26c519e5304f6a8a064efc3fa09
# Only these GN inputs from Catapult are used by the static V8 build.
catapult=https://chromium.googlesource.com/catapult/+/f44fbfda510b51755b644a7b76c71d0804aa653e
while read -r sha name; do
    dest=third_party/catapult/$name
    if ! echo "$sha  $dest" | sha256sum --status -c - 2>/dev/null; then
        mkdir -p "$(dirname "$dest")"
        curl -fsSL --retry 3 "$catapult/$name?format=TEXT" | base64 -d > "$dest"
        echo "$sha  $dest" | sha256sum -c -
    fi
done <<'GN'
abc894beb965d4ad1ebbbdb29a07589d5ca5f4df1422a66abe82b683c53b804c tracing/BUILD.gn
487370ad5af6f37b7e8ad00dcbf5795c20f9c9d824463bc71c5481bafbf065a9 tracing/trace_viewer.gni
e131678bf68ea3cbb1285a5061dc03dd8b41fe9aec85faeba99b93bcf60e8bf0 third_party/vinn/BUILD.gn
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
    if [[ ! -f "$CLANG_BASE_PATH/.installed" ]]; then
        mkdir -p "$CLANG_BASE_PATH"
        # Chromium ships Android compiler builtins separately from host Clang.
        for package in clang clang-android-runtime-library; do
            read -r url sha < <(PYTHONPATH=tools python3 - "$package" <<'PY'
import sys
from v8_deps import deps
dep = deps['third_party/llvm-build/Release+Asserts']
prefix = f'Linux_x64/{sys.argv[1]}-llvmorg-'
obj, = (o for o in dep['objects'] if o['object_name'].startswith(prefix))
print(f"https://storage.googleapis.com/{dep['bucket']}/{obj['object_name']}", obj['sha256sum'])
PY
            )
            curl -fsSL --retry 3 "$url" -o "$work/$package.tar.xz"
            echo "$sha  $work/$package.tar.xz" | sha256sum -c -
            tar -xJf "$work/$package.tar.xz" -C "$CLANG_BASE_PATH"
        done
        touch "$CLANG_BASE_PATH/.installed"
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
