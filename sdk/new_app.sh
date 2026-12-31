#!/bin/sh
# The old way to start an app; now `veilpack new` (sdk/README.md):
#   sh sdk/new_app.sh c|rust|game-c|game-rust|editor-c FOLDER APP_ID ["App name"]
set -e
SDK=$(cd "$(dirname "$0")" && pwd)
for V in "$SDK/../veilpack" "$SDK/../tools/veilpack/target/release/veilpack"; do
    for F in "$V" "$V.exe"; do
        if [ -f "$F" ]; then exec "$F" new "$@"; fi
    done
done
echo "veilpack isn't built yet: sh $SDK/build_veilpack.sh" >&2
exit 1
