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
# auto 允许移除源码。显式选择 full 时缺少任一组件即停止。
mode=${DOGO_BUILD:-standard}
case "$mode" in
  auto|minimal|standard|full) ;;
  *) echo "DOGO_BUILD 只接受 minimal、standard、full、auto" >&2; exit 1 ;;
esac
cargo_flags+=(--no-default-features)
plugin_swift=()
plugin_flags=()
if [[ "$mode" != minimal ]]; then
  if [[ -f plugins/vision/server.rs && -f plugins/vision/recognize.m ]]; then
    cargo_flags+=(--features vision)
    plugin_flags+=(-D DOGO_PLUGIN_VISION)
  elif [[ "$mode" == full ]]; then
    echo "缺少视觉插件" >&2; exit 1
  fi
fi
if [[ "$mode" == full || "$mode" == auto ]]; then
  for plugin in change_review collaboration delivery experience html_preview memory monitor usage scheduler terminal; do
    if [[ "$plugin" != html_preview ]]; then
      if [[ -f plugins/$plugin/server.rs ]]; then
        cargo_flags+=(--features "$plugin")
      elif [[ "$mode" == full ]]; then
        echo "缺少服务端插件 $plugin" >&2; exit 1
      else
        continue
      fi
    fi
    sources=(plugins/$plugin/desktop/*.swift(N))
    if (( ${#sources} )); then
      plugin_swift+=("${sources[@]}")
      plugin_flags+=(-D "DOGO_PLUGIN_${(U)plugin}")
    elif [[ "$mode" == full ]]; then
      echo "缺少桌面插件 $plugin" >&2; exit 1
    fi
  done
fi
cargo build --locked -p dogoharness --target-dir target "${cargo_flags[@]}"
stage=$(mktemp -d "$PWD/target/desktop.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/DogO.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources" target/desktop-swift-cache
swiftc "${swift_flags[@]}" "${plugin_flags[@]}" -target "$(uname -m)-apple-macosx14.0" -module-cache-path target/desktop-swift-cache apps/desktop/Sources/**/*.swift "${plugin_swift[@]}" -o "$app/MacOS/DogO"
cp "target/$profile/dogoharness" "$app/MacOS/dogoharness"
if [[ $profile == release ]]; then /usr/bin/strip -S "$app/MacOS/dogoharness"; fi
codesign --force --sign "${sign[@]}" "$app/MacOS/dogoharness"
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/build/Icon.swift -o target/icon-builder
target/icon-builder "$app/Resources/DogO.icns"
cp resources/vendor/markdown-it.{min.js,LICENSE} apps/desktop/Sources/Markdown/MarkdownBlocks.js "$app/Resources/"
python3 resources/build_assets.py templates "$app/Resources/templates"
cp apps/desktop/Info.plist "$app/"
codesign --force --sign "${sign[@]}" "$stage/DogO.app"
codesign --verify --strict "$stage/DogO.app"
# 日常构建只缓存签名内容，避免系统索引出第二个应用。
out="$PWD/target/desktop-build"
[[ ! -L "$out" ]] || exit 1
mkdir -p "$out"
rsync -a --delete "$stage/DogO.app/" "$out/"
codesign --verify --deep --strict "$out"
