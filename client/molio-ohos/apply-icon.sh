#!/bin/bash
# Run in the generated DevEco project, never in the source template.
set -euo pipefail
icon="$(dirname "$0")/../../assets/moli-icon.png"
cp "$icon" AppScope/resources/base/media/moli_icon.png
cp "$icon" entry/src/main/resources/base/media/moli_icon.png
sed -i '' -E 's/("(icon|startWindowIcon)"[[:space:]]*:[[:space:]]*")\$media:[^"]+"/\1$media:moli_icon"/g' AppScope/app.json5 entry/src/main/module.json5
grep -q '"\$media:moli_icon"' AppScope/app.json5
grep -q '"icon".*"\$media:moli_icon"' entry/src/main/module.json5
grep -q '"startWindowIcon".*"\$media:moli_icon"' entry/src/main/module.json5
