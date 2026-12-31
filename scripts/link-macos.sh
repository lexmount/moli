#!/bin/sh
set -eu

# rustc puts its toolchain's bin directory on the linker's PATH. Clang
# needs the Mach-O frontend from the gcc-ld subdirectory.
lld=$(command -v rust-lld)

# Translate rustc 1.101's GNU plugin options after Clang expands response files.
export CCC_OVERRIDE_OPTIONS='#s/^-Wl,-plugin-opt=O([0-3]),-plugin-opt=mcpu=([^,]+)$/-Wl,--lto-O\1,-mcpu,\2/'
exec cc -fuse-ld=lld --ld-path="${lld%/*}/gcc-ld/ld64.lld" "$@"
