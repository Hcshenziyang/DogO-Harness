#!/bin/zsh
set -eu
cd "${0:A:h:h}"
if [[ -x target/toolchain/rust/bin/cargo && -x target/toolchain/rust/bin/rustc ]]; then
  export PATH="$PWD/target/toolchain/rust/bin:$PATH"
  export CARGO_HOME="$PWD/target/toolchain/cargo"
fi
cargo build --locked --target-dir target
stage=$(mktemp -d "$PWD/target/desktop.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/DogO.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources" target/desktop-swift-cache
swiftc -target "$(uname -m)-apple-macosx14.0" -module-cache-path target/desktop-swift-cache desktop/*.swift -o "$app/MacOS/DogO"
cp target/debug/dogoharness "$app/MacOS/dogoharness"
codesign --force --sign - "$app/MacOS/dogoharness"
swiftc -module-cache-path target/desktop-swift-cache desktop/build/Icon.swift -o target/icon-builder
target/icon-builder "$app/Resources/DogO.icns"
cp desktop/Info.plist "$app/"
codesign --force --sign - "$stage/DogO.app"
codesign --verify --strict "$stage/DogO.app"
mkdir -p DogO.app
rsync -a --delete "$stage/DogO.app/" DogO.app/
