#!/bin/zsh
set -eu
cd "${0:A:h:h}"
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
[[ $version == $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' desktop/Info.plist) ]] || { echo "版本不一致"; exit 1; }
cargo build --locked --target-dir target "${cargo_flags[@]}"
stage=$(mktemp -d "$PWD/target/desktop.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/DogO.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources" target/desktop-swift-cache
swiftc "${swift_flags[@]}" -target "$(uname -m)-apple-macosx14.0" -module-cache-path target/desktop-swift-cache desktop/*.swift -o "$app/MacOS/DogO"
cp "target/$profile/dogoharness" "$app/MacOS/dogoharness"
if [[ $profile == release ]]; then /usr/bin/strip -S "$app/MacOS/dogoharness"; fi
codesign --force --sign "${sign[@]}" "$app/MacOS/dogoharness"
swiftc -module-cache-path target/desktop-swift-cache desktop/build/Icon.swift -o target/icon-builder
target/icon-builder "$app/Resources/DogO.icns"
cp web/public/vendor/markdown-it.{min.js,LICENSE} desktop/MarkdownBlocks.js "$app/Resources/"
for template in novel-chapter novel-revise; do
  cp "web/public/templates/$template/SKILL.md" "$app/Resources/$template.md"
done
cp desktop/Info.plist "$app/"
codesign --force --sign "${sign[@]}" "$stage/DogO.app"
codesign --verify --strict "$stage/DogO.app"
mkdir -p DogO.app
rsync -a --delete "$stage/DogO.app/" DogO.app/
