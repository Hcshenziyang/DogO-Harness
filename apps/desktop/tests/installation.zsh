#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h:h:h}"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/dogo-install-test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
export DOGO_DATA_DIR="$tmp/data" DOGO_INSTALL_DIR="$tmp/apps"
mkdir "$tmp/old"
sqlite3 "$tmp/old/dogoharness.sqlite3" 'CREATE TABLE runs(status TEXT); INSERT INTO runs VALUES("succeeded");'
echo "LLM_MODEL=fixture" > "$tmp/old/.env"
python3 apps/desktop/import-data.py "$tmp/old" "$DOGO_DATA_DIR"
[[ $(sqlite3 "$DOGO_DATA_DIR/dogoharness.sqlite3" 'SELECT status FROM runs') == succeeded ]]
[[ $(stat -f '%Lp' "$DOGO_DATA_DIR/.env") == 600 ]]
if python3 apps/desktop/import-data.py "$tmp/old" "$DOGO_DATA_DIR" 2>/dev/null; then exit 1; fi
./apps/desktop/install.sh
echo keep > "$DOGO_DATA_DIR/marker"
# 模拟系统服务持有只读文件描述符，此时没有进程在执行旧版程序。
exec 9< "$DOGO_INSTALL_DIR/DogO.app/Contents/MacOS/DogO"
./apps/desktop/install.sh
exec 9<&-
[[ $(cat "$DOGO_DATA_DIR/marker") == keep ]]
# 使用模拟身份验证首次选择和固定指纹。绝不更改本机钥匙串或构建偏好。
(
  export HOME="$tmp/test-home"
  source apps/desktop/local-signing.zsh
  first=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
  second=BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB
  fixture=""
  dogo_development_identities() { print -r -- "$fixture" | dogo_development_fingerprints; }
  dogo_resolve_signer
  [[ -z "$dogo_development_cert" ]]
  dogo_save_signer auto
  if dogo_resolve_signer 2>/dev/null; then exit 1; fi
  fixture="  1) $first \"Apple Development: Demo (TEAM123456)\"
  2) $second \"Developer ID Application: Demo (TEAM123456)\"
     2 valid identities found"
  dogo_resolve_signer
  [[ "$dogo_development_cert" == "$first" ]]
  fixture+=$'\n'"  3) $second \"Apple Development: Other (TEAM123456)\""
  if dogo_resolve_signer 2>/dev/null; then exit 1; fi
  dogo_resolve_signer "${(L)first}"
  dogo_save_signer "$dogo_development_cert"
  dogo_resolve_signer
  [[ "$dogo_development_cert" == "$first" ]]
  if dogo_verify_development "$DOGO_INSTALL_DIR/DogO.app" 2>/dev/null; then exit 1; fi
  fixture="  1) $second \"Apple Development: Other (TEAM123456)\""
  if dogo_resolve_signer 2>/dev/null; then exit 1; fi
  if ./apps/desktop/install.sh 2>/dev/null; then exit 1; fi
  [[ "$(<"$dogo_signing_file")" == "$first" ]]
)
echo "PASS Apple Development selection, pinning, missing key and signature mismatch"
/usr/libexec/PlistBuddy -c 'Set :CFBundleVersion 999999' "$DOGO_INSTALL_DIR/DogO.app/Contents/Info.plist"
if ./apps/desktop/install.sh; then exit 1; fi
echo "PASS isolated migration, installation, replacement and downgrade protection"
