#!/bin/zsh
# 从构建缓存或官方发行包提取签名 CLI。绝不在用户运行时下载或升级。
set -euo pipefail
version=0.86.0
arch=$(uname -m)
case $arch in
  arm64) sha=412c00fce748136335e64c15fc71fa333bf4233a9cdbfce57e8ffbc4270057ce ;;
  x86_64) sha=ea814e7061e0a697c8237f019deb74bc1d91af8a7c83facc32a9e1c9183e8c96 ;;
  *) echo "Cua Driver 不支持 $arch"; exit 1 ;;
esac
file="cua-driver-rs-$version-darwin-$arch-binary.tar.gz"
cache="target/cua/$file"
mkdir -p target/cua
if [[ ! -f "$cache" ]]; then
  tmp=$(mktemp target/cua/download.XXXXXXXX)
  trap 'rm -f "$tmp"' EXIT
  curl -fLsS --retry 2 --max-time 180 --proto '=https' --proto-redir '=https' \
    "https://github.com/trycua/cua/releases/download/cua-driver-rs-v$version/$file" -o "$tmp"
  echo "$sha  $tmp" | shasum -a 256 -c -
  mv "$tmp" "$cache"
fi
echo "$sha  $cache" | shasum -a 256 -c -
tar -xOf "$cache" cua-driver > "$1/MacOS/cua-driver"
chmod 755 "$1/MacOS/cua-driver"
codesign --verify --strict -R='identifier "cua-driver" and certificate leaf[subject.OU] = "YCK386LBJ7"' "$1/MacOS/cua-driver"
cp plugins/computer-use/LICENSE.md "$1/Resources/CuaDriver.LICENSE"

# 独立回收本次 serve，即使桌面进程异常退出也不会留下无人管理的服务。
sign=(-)
if [[ -n ${DOGO_SIGN_IDENTITY:-} ]]; then
  sign=("$DOGO_SIGN_IDENTITY" --options runtime --timestamp)
fi
swiftc -O -target "$arch-apple-macosx14.0" -module-cache-path target/desktop-swift-cache \
  plugins/computer-use/guard/main.swift -o "$1/MacOS/cua-guard"
codesign --force --sign "${sign[@]}" "$1/MacOS/cua-guard"
