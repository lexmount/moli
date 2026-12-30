#!/bin/sh
set -eu

# rustc puts its toolchain's bin directory on the linker's PATH. Clang
# needs the Mach-O frontend from the gcc-ld subdirectory.
lld=$(command -v rust-lld)

# The packaged CLI exports only the Mach-O header. Limit exports at link
# time because strip leaves the original export trie allocation in place.
if [ "${CARGO_BIN_NAME:-}" = moli ]; then
    set -- "$@" -Wl,-exported_symbol,__mh_execute_header
fi

exec cc -fuse-ld=lld --ld-path="${lld%/*}/gcc-ld/ld64.lld" "$@"
