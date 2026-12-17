# Source pins shared by the Linux ARMv7, Android, iOS and OHOS V8 builds.
v8_version=158.1.0
rusty_commit=f7258fb721d8c52a96ea366a94f67c17c846fbfe
v8_commit=297f7771e10071f09a77a53b3d1955957e4ceca5
v8_crate_sha256=9d75077d9df3edb43e4826380649c15c228af8f3d4b4fa1f9565341e8bff6d0f

# Reused source checkouts can already contain the patch. Fail on any other drift.
apply_v8_patch() {
    local tree="$1" patch="$2"
    if ! git -C "$tree" apply --reverse --check "$patch" 2>/dev/null; then
        git -C "$tree" apply "$patch"
    fi
}

apply_arm64_drumbrake_patches() {
    local patches="$1/vendor/v8-$v8_version/patches" tree="$2"
    apply_v8_patch "$tree" "$patches/arm64-drumbrake-flags.patch"
    apply_v8_patch "$tree" "$patches/drumbrake-managed-handles.patch"
}

# V8's metagen runs its own gn desc without --script-executable. GN then
# resolves "python" on PATH, even on hosts that ship only python3.
prepare_v8_python() {
    local bin="$1/host-tools/bin" interpreter="$2"
    mkdir -p "$bin"
    ln -sfn "$interpreter" "$bin/python"
    ln -sfn "$interpreter" "$bin/python3"
    export PATH="$bin:$PATH"
    export PYTHON="$bin/python3"
}
