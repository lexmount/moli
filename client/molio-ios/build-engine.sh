#!/bin/bash
set -euo pipefail

ios=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$ios/../.." && pwd)
work=${MOLI_IOS_BUILD_DIR:-"${TMPDIR:-/tmp}/moli-ios"}
feature=${1:-browser}
case "$feature" in
    smoke|browser) ;;
    *) echo "Usage: $0 [smoke|browser]" >&2; exit 2 ;;
esac

mkdir -p "$work"
work=$(cd "$work" && pwd)
source "$ios/target.sh" device
export CARGO_TARGET_DIR="$work/engine/$feature"

cd "$repo"
cargo rustc --color never --locked --release --target "$target" -p molio-ios --lib \
    --no-default-features --features "$feature" -- --print native-static-libs \
    2>&1 | tee "$work/$feature-cargo.log"
native_libs=$(sed -n 's/^note: native-static-libs: //p' "$work/$feature-cargo.log")
[[ -n "$native_libs" ]]
printf '%s\n' "$native_libs" > "$CARGO_TARGET_DIR/native-static-libs.txt"
