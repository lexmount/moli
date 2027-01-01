set -e
source ~/Library/OpenHarmony/7.0/env.sh
R=$(cd "$(dirname "$0")/../../.." && pwd)
mkdir -p libs/arm64-v8a
lld="$(cd "$R" && dirname "$(rustc --print target-libdir)")/bin/gcc-ld/ld.lld"
"$OHOS_SDK_NATIVE/llvm/bin/aarch64-unknown-linux-ohos-clang" --ld-path="$lld" \
    -Wl,-mllvm,-import-instr-limit=20 \
    -shared -fPIC -O3 -I"$R/client/molio-ohos/include" bridge.c "$R/target/aarch64-unknown-linux-ohos/release/libmolio_ohos.a" -Wl,--gc-sections,--exclude-libs,ALL,-z,now,-z,defs -s -ldl -lm -lc++ -lz -lohinput -ldeviceinfo_ndk.z -lace_napi.z -o libs/arm64-v8a/libmolio.so
cp "$OHOS_SDK_NATIVE/llvm/lib/aarch64-linux-ohos/c++/libc++_shared.so" libs/arm64-v8a/
