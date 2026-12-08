#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target=armv7-unknown-linux-gnueabihf
v8_version=152.2.0
rusty_commit=2768994f664e8a6e3aba27503606c58339136e2a
v8_commit=c4ca1eccb90c5464d826b7713dc27178a53b0cfe

work="${MOLI_LINUX_ARMV7_V8_BUILD_DIR:-$repo_root/target/linux-armv7-v8}"
mkdir -p "$work"
work="$(cd "$work" && pwd)"
source="$work/rusty-v8-source"
if [[ ! -d "$source/.git" ]]; then
    git clone --depth 1 --branch "v$v8_version" https://github.com/denoland/rusty_v8.git "$source"
fi
cd "$source"
[[ "$(git rev-parse HEAD)" == "$rusty_commit" ]]
git submodule update --init --recursive --depth 1 --jobs 8
[[ "$(git -C v8 rev-parse HEAD)" == "$v8_commit" ]]

# Use Moli's binding and Rust sources together so changes that span files
# compile against the same crate during archive generation and final linking.
cp -a "$repo_root/vendor/v8-$v8_version/src/." src/

# The ARM build prepares armhf and i386 sysroots. Rust proc macros also
# need Chromium's amd64 sysroot to build and run on the host.
python3 build/linux/sysroot_scripts/install-sysroot.py --arch=amd64

export RUSTUP_TOOLCHAIN="$(cat "$repo_root/rust-toolchain")"
export CARGO_TARGET_DIR="$work/v8-build"
export RUSTY_V8_GLIBC_PREFIX="${RUSTY_V8_GLIBC_PREFIX:-/usr/arm-linux-gnueabihf}"
export V8_FROM_SOURCE=1
export GN_ARGS='use_glib=false'
unset EXTRA_GN_ARGS DOCS_RS DENO_TRYBUILD RUSTY_V8_SKIP_DOWNLOAD V8_FORCE_DEBUG
cargo build --locked --release --target "$target"

gn="$CARGO_TARGET_DIR/$target/release/gn_out"
[[ -f "$gn/args.gn" ]] || gn="$CARGO_TARGET_DIR/$target/release/build/gn_out"
artifacts="$work/artifacts"
mkdir -p "$artifacts"
cp "$gn/obj/librusty_v8.a" "$gn/src_binding.rs" "$artifacts/"
(cd "$artifacts" && sha256sum librusty_v8.a src_binding.rs > SHA256SUMS)
