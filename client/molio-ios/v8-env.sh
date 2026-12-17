# Verify the selected V8 archive before exposing it to Cargo.
source "$repo/scripts/v8-version.sh"
source "$ios/target.sh" "$1"
if [[ ! -f "$artifacts/SHA256SUMS" ]]; then
    echo "Build the iOS V8 artifacts with $ios/build-v8.sh $platform first." >&2
    exit 1
fi
(cd "$artifacts"; shasum -a 256 -c SHA256SUMS)
if ! (cd "$repo/vendor/v8-$v8_version/src"; shasum -a 256 -c "$artifacts/binding-source.sha256"); then
    echo "V8 bindings changed. Run $ios/build-v8.sh again." >&2
    exit 1
fi
grep -Fxq "target_environment = \"$platform\"" "$artifacts/args.gn"
grep -Fxq 'cppgc_enable_caged_heap = false' "$artifacts/args.gn"
grep -Fxq 'v8_drumbrake_bounds_checks = true' "$artifacts/args.gn"

export RUSTY_V8_ARCHIVE="$artifacts/librusty_v8.a"
export RUSTY_V8_SRC_BINDING_PATH="$artifacts/src_binding.rs"
export RUSTY_V8_ARCHIVE_SHA256=$(awk '$2 == "librusty_v8.a" {print $1}' "$artifacts/SHA256SUMS")
export MOLIO_IOS_V8_CXX=$(cat "$artifacts/clangxx.path")
export MOLIO_IOS_V8_SOURCE="$work/rusty_v8-$v8_version"
export MOLIO_IOS_V8_DEFINES="$artifacts/cxx-defines.txt"
unset V8_FROM_SOURCE RUSTY_V8_SKIP_DOWNLOAD DOCS_RS DENO_TRYBUILD V8_FORCE_DEBUG GN_ARGS
