#!/bin/sh
set -eu

# rustc puts its own linker tools on PATH. Use the matching LLVM version
# even when the distribution ships an older ld.lld.
lld=$(command -v rust-lld)
exec cc "-B${lld%/*}/gcc-ld/" -fuse-ld=lld "$@"
