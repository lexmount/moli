#!/bin/bash
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
ios="$repo/client/molio-ios"
work=${MOLI_IOS_BUILD_DIR:-"${TMPDIR:-/tmp}/moli-ios"}
mkdir -p "$work"
work=$(cd "$work" && pwd)
source "$ios/target.sh" "${1:?Expected device or simulator}"
export CARGO_TARGET_DIR="$work/engine/headless"

cd "$repo"
slice="$work/slices/$platform"
mkdir -p "$slice/Headers"
# Let the Headless job report a render thread panic to the embedding app.
CARGO_PROFILE_RELEASE_PANIC=unwind cargo rustc --color never --locked --release --target "$target" -p moli-headless \
    --lib --crate-type staticlib -- --print native-static-libs 2>&1 | tee "$work/headless-$platform.log"
sed -n 's/^note: native-static-libs: //p' "$work/headless-$platform.log" > "$slice/native-static-libs.txt"
[[ -s "$slice/native-static-libs.txt" ]]

# Xcode cannot package an archive of LLVM 23 bitcode. Finish ThinLTO with
# rustc's linker and keep its relocatable objects. Only the temporary link
# may defer system imports. Both final client links must resolve them.
lld="$(dirname "$(rustc --print target-libdir)")/bin/gcc-ld/ld64.lld"
os=ios
[[ $platform == simulator ]] && os=ios-simulator
input="$CARGO_TARGET_DIR/$target/release/libmoli_headless.a"
objects=$(mktemp -d "$work/native-$platform.XXXXXXXX")
trap 'rm -rf "$objects"' EXIT
"$lld" -dylib -arch arm64 -platform_version "$os" "$IPHONEOS_DEPLOYMENT_TARGET" "$(xcrun --sdk "$sdk" --show-sdk-version)" \
    -force_load "$input" -undefined dynamic_lookup --lto-O3 --threads=3 \
    -mllvm -import-instr-limit=28 \
    -object_path_lto "$objects" -o "$objects/link.dylib"

# Retain the native members too. Darwin archives can have duplicate member
# names, so extracting by name with ar -x would silently overwrite objects.
python3 - "$input" "$objects" <<'PY'
import pathlib
import sys

directory = pathlib.Path(sys.argv[2])
members = sorted(directory.glob('*.lto.o'))
if not members:
    sys.exit("The iOS link produced no native ThinLTO objects")
with open(sys.argv[1], 'rb') as archive:
    if archive.read(8) != b'!<arch>\n':
        sys.exit("Expected a Darwin static archive")
    while header := archive.read(60):
        if header[58:] != b'`\n':
            sys.exit("Invalid archive member header")
        size = int(header[48:58])
        # BSD extended names occupy the first bytes of the member.
        length = int(header[3:16]) if header.startswith(b'#1/') else 0
        if length > size:
            sys.exit("Invalid archive member name")
        name = archive.read(length) if length else header[:16]
        data = archive.read(size - length)
        if len(data) != size - length:
            sys.exit("Truncated archive member")
        archive.read(size % 2)
        if name.startswith(b'__.SYMDEF') or data.startswith((b'BC\xc0\xde', b'\xde\xc0\x17\x0b')):
            continue
        if not data.startswith(b'\xcf\xfa\xed\xfe'):
            sys.exit(f"Unexpected iOS archive member {name!r}")
        obj = directory / f'native-{len(members)}.o'
        obj.write_bytes(data)
        members.append(obj)
(directory / "files").write_text(''.join(f'{obj}\n' for obj in members))
PY
xcrun libtool -static -no_warning_for_no_symbols -filelist "$objects/files" -o "$slice/libMoliHeadless.a"
[[ $(xcrun lipo -archs "$slice/libMoliHeadless.a") == arm64 ]]
cp moli-headless/include/moli_headless.h "$slice/Headers/"
python3 moli-headless/copy-v8-licenses.py "$target" "$slice/licenses"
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
