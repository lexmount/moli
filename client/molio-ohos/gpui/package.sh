#!/bin/bash
set -euo pipefail
src=$(cd "$(dirname "$0")" && pwd)
dev=${DEVECO_HOME:-/Applications/DevEco-Studio.app/Contents}
export DEVECO_SDK_HOME="$dev/sdk" JAVA_HOME="$dev/jbr/Contents/Home" PATH="$dev/tools/node/bin:$dev/tools/ohpm/bin:$PATH"
cd "$1/example/ohos"
cp build-profile.template.json5 build-profile.json5
python3 - <<'PY'
import json,pathlib
def edit(path, **values):
    p=pathlib.Path(path)
    obj=json.loads(p.read_text())
    obj['module'].update(values)
    p.write_text(json.dumps(obj,indent=2))
edit('entry/src/main/module.json5',requestPermissions=[{"name":"ohos.permission.INTERNET"}])
PY
sed 's/com.ohosrs.gpuiohos.example/com.lexmount.molio.gpuiprobe/' AppScope/app.template.json5 >AppScope/app.json5
sed -i '' 's/GPUI OHOS Example/Molio GPUI/' AppScope/resources/base/element/string.json
bash "$src/../apply-icon.sh"
lib=entry/libs/arm64-v8a
mkdir -p "$lib"
cp $CARGO_TARGET_DIR/aarch64-unknown-linux-ohos/debug/libgpui_demo.so "$lib/"
cp "$OHOS_SDK_NATIVE/llvm/lib/aarch64-linux-ohos/c++/libc++_shared.so" "$lib/"
ohpm install --all
"$dev/tools/hvigor/bin/hvigorw" assembleHap --mode module -p module=entry@default -p product=default -p buildMode=debug --no-daemon
