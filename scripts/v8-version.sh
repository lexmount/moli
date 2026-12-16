# Source pins shared by the Linux ARMv7, Android, iOS and OHOS V8 builds.
v8_version=152.2.0
rusty_commit=2768994f664e8a6e3aba27503606c58339136e2a
v8_commit=c4ca1eccb90c5464d826b7713dc27178a53b0cfe
v8_crate_sha256=a10fe1a92da5c32c7c7f838ce36c0ccfcfd5edf0865b58bdde820aa64cea9888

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
