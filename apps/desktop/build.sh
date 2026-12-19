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
cargo build --locked -p dogoharness --target-dir target "${cargo_flags[@]}"
stage=$(mktemp -d "$PWD/target/desktop.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/DogO.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources" target/desktop-swift-cache
plugin_swift=()
plugin_flags=()
if [[ -f plugins/html_preview/desktop/HTMLPreview.swift ]]; then
  plugin_swift+=(plugins/html_preview/desktop/*.swift)
  plugin_flags+=(-D DOGO_PLUGIN_HTML_PREVIEW)
fi
if [[ -f plugins/usage/desktop/UsagePanel.swift ]]; then
  plugin_swift+=(plugins/usage/desktop/*.swift)
  plugin_flags+=(-D DOGO_PLUGIN_USAGE)
fi
if [[ -f plugins/scheduler/desktop/ConversationSchedule.swift ]]; then
  plugin_swift+=(plugins/scheduler/desktop/*.swift)
  plugin_flags+=(-D DOGO_PLUGIN_SCHEDULER)
fi
swiftc "${swift_flags[@]}" "${plugin_flags[@]}" -target "$(uname -m)-apple-macosx14.0" -module-cache-path target/desktop-swift-cache apps/desktop/*.swift "${plugin_swift[@]}" -o "$app/MacOS/DogO"
cp "target/$profile/dogoharness" "$app/MacOS/dogoharness"
if [[ $profile == release ]]; then /usr/bin/strip -S "$app/MacOS/dogoharness"; fi
codesign --force --sign "${sign[@]}" "$app/MacOS/dogoharness"
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/build/Icon.swift -o target/icon-builder
target/icon-builder "$app/Resources/DogO.icns"
cp resources/vendor/markdown-it.{min.js,LICENSE} apps/desktop/MarkdownBlocks.js "$app/Resources/"
python3 resources/build_assets.py templates "$app/Resources/templates"
cp apps/desktop/Info.plist "$app/"
codesign --force --sign "${sign[@]}" "$stage/DogO.app"
codesign --verify --strict "$stage/DogO.app"
mkdir -p DogO.app
rsync -a --delete "$stage/DogO.app/" DogO.app/
