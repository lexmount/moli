#!/bin/bash
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
work=${MOLI_IOS_BUILD_DIR:-"${TMPDIR:-/tmp}/moli-ios"}
work=$(cd "$work" && pwd)
cd "$work/slices"
for platform in device simulator; do
    (cd "$platform" && shasum -a 256 -c SHA256SUMS)
    cmp "$repo/moli-headless/include/moli_headless.h" "$platform/Headers/moli_headless.h"
done

stage=$(mktemp -d "$work/xcframework.XXXXXXXX")
bundle="$stage/MoliHeadless.xcframework"
xcodebuild -create-xcframework \
    -library "$PWD/device/libMoliHeadless.a" -headers "$PWD/device/Headers" \
    -library "$PWD/simulator/libMoliHeadless.a" -headers "$PWD/simulator/Headers" \
    -output "$bundle"

# Both architectures are arm64. Inspect the platform variant and link a C
# consumer against each packaged slice with its own SDK and linker flags.
lld="$(cd "$repo" && dirname "$(rustc --print target-libdir)")/bin/gcc-ld/ld64.lld"
python3 - "$repo" "$bundle" "$work" "$lld" <<'PY'
import pathlib
import plistlib
import shlex
import subprocess
import sys

repo, bundle, work = map(pathlib.Path, sys.argv[1:4])
libraries = plistlib.loads((bundle / 'Info.plist').read_bytes())['AvailableLibraries']
expected = {'device': 'iphoneos', 'simulator': 'iphonesimulator'}
for lib in libraries:
    variant = lib.get('SupportedPlatformVariant', 'device')
    if lib['SupportedPlatform'] != 'ios' or lib['SupportedArchitectures'] != ['arm64']:
        sys.exit(f"Unexpected XCFramework entry {lib}")
    sdk = expected.pop(variant)
    directory = bundle / lib['LibraryIdentifier']
    target = 'arm64-apple-ios14.0' + ('-simulator' if variant == 'simulator' else '')
    flags = (work / 'slices' / variant / 'native-static-libs.txt').read_text()
    (bundle.parent / f'{variant}-linker-flags.txt').write_text(flags)
    # Check the LLVM link first, then require an ordinary Xcode consumer
    # to work too. Run the latter executable in the simulator smoke test.
    driver = ['xcrun', '--sdk', sdk, 'clang']
    inputs = [
        '-target', target, '-std=c11', '-fmodules',
        '-Wall', '-Wextra', '-Werror', '-I', directory / lib['HeadersPath'],
        repo / 'moli-headless/examples/smoke.c', directory / lib['LibraryPath'],
        *shlex.split(flags),
    ]
    # Select LLD's platform flags separately from its executable path.
    subprocess.run([*driver, '-fuse-ld=lld', f'--ld-path={sys.argv[4]}', *inputs, '-o',
                    work / f'headless-lld-{variant}'], check=True)
    subprocess.run([*driver, *inputs, '-o', work / f'headless-smoke-{variant}'], check=True)
if expected:
    sys.exit(f"Missing XCFramework variants {expected}")
PY
cd "$stage"
cp -R "$work/slices/device/licenses" .
cp "$repo"/LICENSE-{MIT,APACHE} "$repo/moli-headless/README.md" .
cp -R "$repo/moli-headless/include" "$repo/moli-headless/examples" .
sed 's|([.][.]/README.md)|(README.md)|g' "$repo/moli-headless/ios/README.md" > iOS.md
mkdir -p "$work/dist"
ditto -c -k . "$work/dist/MoliHeadless.xcframework.zip"
cd "$work/dist"
shasum -a 256 MoliHeadless.xcframework.zip > SHA256SUMS
echo "XCFramework and linker flags packaged in $PWD"
