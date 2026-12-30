#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h:h}"
umask 077
source apps/desktop/local-signing.zsh
dogo_resolve_signer
dest=${DOGO_INSTALL_DIR:-/Applications}
data=${DOGO_DATA_DIR:-"$HOME/Library/Application Support/DogO-Harness"}
[[ "$dest" == /* && "$data" == /* && ! -L "$dest" && ! -L "$data" ]] || exit 2
mkdir -p "$dest"
app="$dest/DogO.app"
stage=$(mktemp -d "$dest/.dogo-install.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
read_info() { /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist"; }
[[ ! -L "$app" ]] || { echo "目标是符号链接，停止安装"; exit 1; }
if [[ -e "$app" ]]; then
  [[ $(read_info "$app" CFBundleIdentifier) == dev.dogoharness.desktop ]] || { echo "目标属于其他应用"; exit 1; }
  [[ $(read_info "$app" CFBundleVersion) -le $(read_info target/desktop-build CFBundleVersion) ]] || { echo "已安装更新版本"; exit 1; }
  # 只匹配执行映像，系统隐私服务 tccd 在退出后仍可能只读打开此文件。
  if [[ -n "$(/usr/sbin/lsof -a -d txt -t "$app/Contents/MacOS/DogO" || true)" ]]; then echo "请先退出正在运行的目标应用"; exit 1; fi
fi
ditto target/desktop-build "$stage/DogO.app"
codesign --verify --deep --strict "$stage/DogO.app"
dogo_verify_development "$stage/DogO.app"
if [[ "${1:-}" == --import && ! -e "$data" ]]; then
  python3 apps/desktop/import-data.py "$PWD" "$data"
fi
mkdir -p "$data"
if [[ -d "$app" ]]; then
  # Keep the current bundle until an atomic exchange has succeeded.
  python3 - "$app" "$stage/DogO.app" <<'PY'
import ctypes,os,sys
libc=ctypes.CDLL(None,use_errno=True)
if libc.renamex_np(os.fsencode(sys.argv[1]),os.fsencode(sys.argv[2]),2):
    raise OSError(ctypes.get_errno(),"安装失败，原应用保持不变")
PY
else
  mv "$stage/DogO.app" "$app"
fi
codesign --verify --deep --strict "$app"
echo "DogO $(read_info "$app" CFBundleShortVersionString) · $app"
