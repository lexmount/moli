#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/env.sh"
export "BINDGEN_EXTRA_CLANG_ARGS_$key=--target=$target$api --sysroot=$tool/sysroot -resource-dir=$("$tool/bin/clang" -print-resource-dir)"
export CARGO_TARGET_DIR="$work/engine"
lib=libmoli_headless.so
# Rust links with -nodefaultlibs. V8's arm64 cache flush needs the NDK
# compiler runtime. Ask the matching Clang driver for its builtins archive.
builtins=$("$tool/bin/$target$api-clang" --print-libgcc-file-name)
[[ -f $builtins ]]
# Keep the NDK driver and use the linker matching rustc's bitcode.
lld="$(dirname "$(rustc --print target-libdir)")/bin/gcc-ld/ld.lld"
# Let the Headless job report a render thread panic to the embedding app.
CARGO_PROFILE_RELEASE_PANIC=unwind cargo rustc --locked --release --target "$target" -p moli-headless --lib --crate-type cdylib -- \
    -C link-arg="--ld-path=$lld" -C link-arg=-Wl,-soname,"$lib" -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,defs -C link-arg="$builtins"

out="$work/dist"
dir="$out/jniLibs/$abi"
mkdir -p "$dir" "$out/include" "$work/smoke/$abi"
cp moli-headless/include/moli_headless.h "$out/include/"
cp LICENSE-APACHE LICENSE-MIT moli-headless/README.md "$out/"
cp -R moli-headless/examples "$out/"
sed 's|([.][.]/README.md)|(README.md)|g' moli-headless/android/README.md > "$out/Android.md"
python3 moli-headless/copy-v8-licenses.py "$target" "$out/licenses"
cp "$tool/NOTICE" "$out/licenses/android-ndk"
"$tool/bin/llvm-strip" --strip-unneeded -o "$dir/$lib" "$CARGO_TARGET_DIR/$target/release/$lib"
# Android calls this entry point when the app loads the packaged library.
"$tool/bin/llvm-nm" -D --defined-only "$dir/$lib" | grep -E '[[:space:]]JNI_OnLoad$'
"$tool/bin/llvm-readelf" -d "$dir/$lib" > "$work/$abi-dynamic.txt"
if grep -Fq '[libc++_shared.so]' "$work/$abi-dynamic.txt"; then
    cp "$tool/sysroot/usr/lib/$target/libc++_shared.so" "$dir/"
fi
for file in "$dir"/*.so; do
    "$tool/bin/llvm-readelf" -h "$file" | grep 'Machine:' | grep -F "$machine"
    alignments=$("$tool/bin/llvm-readelf" -lW "$file" | awk '$1 == "LOAD" {print $NF}')
    [[ -n $alignments ]]
    for alignment in $alignments; do
        (( alignment >= 16384 )) || { echo "Unaligned segment in $file" >&2; exit 1; }
    done
done
# Link the smoke test against the distributed .so to check every C API symbol.
"$tool/bin/$target$api-clang" -std=c11 -Wall -Wextra -Werror -I "$out/include" \
    moli-headless/examples/smoke.c -L "$dir" -Wl,-rpath-link,"$dir" -lmoli_headless \
    -o "$work/smoke/$abi/headless-smoke"
(cd "$out" && sha256sum include/*.h jniLibs/"$abi"/*.so > "SHA256SUMS-$abi")
