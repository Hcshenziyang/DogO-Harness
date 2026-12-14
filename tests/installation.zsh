#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h}"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/dogo-install-test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
export DOGO_DATA_DIR="$tmp/data" DOGO_INSTALL_DIR="$tmp/apps"
mkdir "$tmp/old"
sqlite3 "$tmp/old/dogoharness.sqlite3" 'CREATE TABLE runs(status TEXT); INSERT INTO runs VALUES("succeeded");'
echo "LLM_MODEL=fixture" > "$tmp/old/.env"
python3 desktop/import-data.py "$tmp/old" "$DOGO_DATA_DIR"
[[ $(sqlite3 "$DOGO_DATA_DIR/dogoharness.sqlite3" 'SELECT status FROM runs') == succeeded ]]
[[ $(stat -f '%Lp' "$DOGO_DATA_DIR/.env") == 600 ]]
if python3 desktop/import-data.py "$tmp/old" "$DOGO_DATA_DIR" 2>/dev/null; then exit 1; fi
./desktop/install.sh
echo keep > "$DOGO_DATA_DIR/marker"
./desktop/install.sh
[[ $(cat "$DOGO_DATA_DIR/marker") == keep ]]
/usr/libexec/PlistBuddy -c 'Set :CFBundleVersion 999999' "$DOGO_INSTALL_DIR/DogO.app/Contents/Info.plist"
if ./desktop/install.sh; then exit 1; fi
echo "PASS isolated migration, installation, replacement and downgrade protection"
