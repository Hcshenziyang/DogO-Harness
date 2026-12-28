#!/bin/zsh
set -eu
cd "${0:A:h:h:h}"
if [[ -x target/toolchain/rust/bin/cargo && -x target/toolchain/rust/bin/rustc ]]; then
  export PATH="$PWD/target/toolchain/rust/bin:$PATH"
  export CARGO_HOME="$PWD/target/toolchain/cargo"
fi
profile=debug
cargo_flags=()
swift_flags=()
plugin_sources=()
sign=(-)
if [[ ${DOGO_RELEASE:-0} = 1 ]]; then
  profile=release
  # The project-local Rust distribution may not include a working rust-objcopy.
  export CARGO_PROFILE_RELEASE_STRIP=false
  cargo_flags=(--release)
  swift_flags=(-O)
fi
if [[ -n ${DOGO_SIGN_IDENTITY:-} ]]; then
  [[ "$DOGO_SIGN_IDENTITY" == "Developer ID Application:"* ]] || { echo "需要 Developer ID Application 证书"; exit 1; }
  sign=("$DOGO_SIGN_IDENTITY" --options runtime --timestamp)
fi
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
[[ $version == $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' apps/desktop/Info.plist) ]] || { echo "版本不一致"; exit 1; }
# 桌面和服务按同一份源码清单装配。独立体验版只加载协作室，使用自己的签名标识和缓存。
variant=${DOGO_BUILD:-standard}
out="$PWD/target/desktop-build"
cargo_flags+=(--no-default-features)
if [[ "$variant" == room ]]; then
  [[ -f plugins/collaboration/server.rs ]] || { echo "缺少协作室插件"; exit 1; }
  swift_flags+=(-D DOGO_ROOM_PREVIEW)
  out="$PWD/target/room-build"
elif [[ "$variant" != minimal ]]; then
  if [[ -f plugins/compression/server.rs ]]; then cargo_flags+=(--features compression); fi
  if [[ -f plugins/greeting/server.rs && -f plugins/scheduler/server.rs ]]; then cargo_flags+=(--features triggers); fi
  if [[ -f plugins/computer-use/embed.zsh ]]; then
    embed_cua=1
    swift_flags+=(-D DOGO_CUA)
    plugin_sources+=(plugins/computer-use/*.swift)
  fi
  if [[ -f plugins/conversation-tree/BranchTree.swift ]]; then
    swift_flags+=(-D DOGO_BRANCHES)
    plugin_sources+=(plugins/conversation-tree/*.swift)
  fi
fi
if [[ "$variant" != minimal && -f plugins/collaboration/server.rs ]]; then
  cargo_flags+=(--features collaboration)
  swift_flags+=(-D DOGO_COLLABORATION)
  plugin_sources+=(plugins/collaboration/*.swift)
fi
# 小柚只进入独立体验包。其他构建不编译插件，也不下载语音资源。
if [[ "$variant" == companion ]]; then
  [[ -f plugins/companion/CompanionPreview.swift ]] || { echo "缺少小柚插件"; exit 1; }
  swift_flags+=(-D DOGO_COMPANION_PREVIEW)
  plugin_sources+=(plugins/companion/*.swift)
  out="$PWD/target/DogO 小柚.app"
fi
mkdir -p target
stage=$(mktemp -d "$PWD/target/desktop.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/DogO.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources" target/desktop-swift-cache
# 先保存这次 Cargo 产物，避免较长的 Swift 编译期间被另一种功能组合覆盖。
cargo build --locked -p dogoharness --target-dir target "${cargo_flags[@]}"
cp "target/$profile/dogoharness" "$app/MacOS/dogoharness"
swiftc "${swift_flags[@]}" -target "$(uname -m)-apple-macosx14.0" -module-cache-path target/desktop-swift-cache apps/desktop/Sources/**/*.swift "${plugin_sources[@]}" -o "$app/MacOS/DogO"
if [[ $profile == release ]]; then /usr/bin/strip -S "$app/MacOS/dogoharness"; fi
codesign --force --sign "${sign[@]}" "$app/MacOS/dogoharness"
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/build/Icon.swift -o "$stage/icon-builder"
"$stage/icon-builder" "$app/Resources/DogO.icns"
cp resources/vendor/markdown-it.{min.js,LICENSE} apps/desktop/Sources/Markdown/MarkdownBlocks.js "$app/Resources/"
python3 resources/build_assets.py templates "$app/Resources/templates"
if [[ ${embed_cua:-0} == 1 ]]; then
  zsh plugins/computer-use/embed.zsh "$app"
fi
cp apps/desktop/Info.plist "$app/"
if [[ "$variant" == room ]]; then
  /usr/libexec/PlistBuddy -c 'Set :CFBundleIdentifier dev.dogoharness.room.preview' \
    -c 'Set :CFBundleName DogO 协作室' "$app/Info.plist"
elif [[ "$variant" == companion ]]; then
  zsh plugins/companion/embed.zsh "$app" "${sign[@]}"
fi
codesign --force --sign "${sign[@]}" "$stage/DogO.app"
codesign --verify --strict "$stage/DogO.app"
# 日常构建只缓存签名内容，避免系统索引出第二个应用。
[[ ! -L "$out" ]] || exit 1
mkdir -p "$out"
rsync -a --delete "$stage/DogO.app/" "$out/"
codesign --verify --deep --strict "$out"
