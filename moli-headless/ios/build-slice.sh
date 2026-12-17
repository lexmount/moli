#!/bin/bash
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
ios="$repo/client/molio-ios"
work=${MOLI_IOS_BUILD_DIR:-"${TMPDIR:-/tmp}/moli-ios"}
mkdir -p "$work"
work=$(cd "$work" && pwd)
source "$ios/v8-env.sh" "${1:?Expected device or simulator}"
export CARGO_TARGET_DIR="$work/engine/headless"

cd "$repo"
slice="$work/slices/$platform"
mkdir -p "$slice/Headers"
# Let the Headless job report a render thread panic to the embedding app.
CARGO_PROFILE_RELEASE_PANIC=unwind cargo rustc --color never --locked --release --target "$target" -p moli-headless \
    --lib --crate-type staticlib -- --print native-static-libs 2>&1 | tee "$work/headless-$platform.log"
sed -n 's/^note: native-static-libs: //p' "$work/headless-$platform.log" > "$slice/native-static-libs.txt"
[[ -s "$slice/native-static-libs.txt" ]]
cp "$CARGO_TARGET_DIR/$target/release/libmoli_headless.a" "$slice/libMoliHeadless.a"
[[ $(xcrun lipo -archs "$slice/libMoliHeadless.a") == arm64 ]]
cp moli-headless/include/moli_headless.h "$slice/Headers/"
mkdir -p "$slice/licenses"
cp "$MOLIO_IOS_V8_SOURCE/LICENSE" "$slice/licenses/rusty_v8"
cp "$MOLIO_IOS_V8_SOURCE/v8"/LICENSE* "$slice/licenses/"
cp "$MOLIO_IOS_V8_SOURCE/third_party/libc++/src/LICENSE.TXT" "$slice/licenses/libc++"
cp "$MOLIO_IOS_V8_SOURCE/third_party/libc++abi/src/LICENSE.TXT" "$slice/licenses/libc++abi"
# Let Clang module clients link the same system dependencies as the C smoke test.
python3 - "$slice" <<'PY'
import pathlib
import shlex
import sys

path = pathlib.Path(sys.argv[1])
flags = iter(shlex.split((path / "native-static-libs.txt").read_text()))
links = {}
for arg in flags:
    if arg == "-framework":
        links[f'link framework "{next(flags)}"'] = None
    elif arg.startswith("-l"):
        links[f'link "{arg[2:]}"'] = None
    else:
        sys.exit(f"Unrecognized native linker flag {arg}")
with (path / "Headers/module.modulemap").open("w") as out:
    print('module MoliHeadless {', '  header "moli_headless.h"', '  export *', sep='\n', file=out)
    for link in links:
        print("  " + link, file=out)
    print("}", file=out)
PY
(cd "$slice" && shasum -a 256 libMoliHeadless.a Headers/* native-static-libs.txt licenses/* > SHA256SUMS)
