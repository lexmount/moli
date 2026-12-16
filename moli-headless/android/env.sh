# Sourced by the two Android build steps.
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
source "$repo/scripts/v8-version.sh"
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Use a Linux x86-64 build host' >&2; exit 1; }
case ${1:-} in
    arm64-v8a) target=aarch64-linux-android; cpu=arm64; machine=AArch64 ;;
    x86_64) target=x86_64-linux-android; cpu=x64; machine='Advanced Micro Devices X86-64' ;;
    *) echo "Usage: $0 arm64-v8a|x86_64" >&2; exit 2 ;;
esac
abi=$1
api=28
export ANDROID_NDK_HOME=${ANDROID_NDK_HOME:?"Set ANDROID_NDK_HOME to the Android NDK r28c directory"}
export ANDROID_NDK_HOME=$(cd "$ANDROID_NDK_HOME" && pwd)
grep -Fxq 'Pkg.Revision = 28.2.13676358' "$ANDROID_NDK_HOME/source.properties"
export ANDROID_NDK="$ANDROID_NDK_HOME" ANDROID_NDK_ROOT="$ANDROID_NDK_HOME"
tool="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64"
work=${MOLI_ANDROID_BUILD_DIR:-"$repo/target/headless-android"}
mkdir -p "$work"
work=$(cd "$work" && pwd)
src="$work/rusty_v8-$v8_version"
v8="$work/v8/$abi"
export RUSTUP_TOOLCHAIN=$(cat rust-toolchain)
key=${target//-/_}
export "CARGO_TARGET_${key^^}_LINKER=$tool/bin/$target$api-clang"
export "CC_$key=$tool/bin/$target$api-clang" "CXX_$key=$tool/bin/$target$api-clang++" "AR_$key=$tool/bin/llvm-ar"
# Bionic provides memrchr. Suppress compact-enc-det's incompatible fallback.
export "CXXFLAGS_$key=-DHAVE_MEMRCHR=1"
unset DENO_TRYBUILD DOCS_RS V8_FORCE_DEBUG RUSTY_V8_SKIP_DOWNLOAD V8_FROM_SOURCE GN_ARGS EXTRA_GN_ARGS
