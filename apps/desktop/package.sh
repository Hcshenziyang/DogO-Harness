#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h:h}"
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' target/desktop-build/Contents/Info.plist)
kind=local
profile=${DOGO_NOTARY_PROFILE:-}
if [[ -n ${DOGO_SIGN_IDENTITY:-} || -n $profile ]]; then
  [[ -n $profile && -n ${DOGO_SIGN_IDENTITY:-} ]] || { echo "正式包需要签名身份和公证配置"; exit 1; }
  codesign --verify --deep --strict -R='anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and identifier "dev.dogoharness.desktop"' target/desktop-build
  kind=release
fi
codesign --verify --deep --strict target/desktop-build
stage=$(mktemp -d "$PWD/target/package.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/root" target/packages
app="$stage/root/DogO.app"
ditto target/desktop-build "$app"
codesign --verify --deep --strict "$app"
if [[ $kind == release ]]; then
  ditto -c -k --keepParent "$app" "$stage/app.zip"
  xcrun notarytool submit "$stage/app.zip" --keychain-profile "$profile" --wait
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
  spctl --assess --type execute "$app"
fi
ln -s /Applications "$stage/root/Applications"
name="DogO-$version-$(uname -m)"
if [[ $kind == local ]]; then name="$name-local"; fi
image="$stage/$name.dmg"
hdiutil create -volname "DogO $version" -srcfolder "$stage/root" -format UDZO -fs HFS+ "$image"
if [[ $kind == release ]]; then
  codesign --force --timestamp --sign "$DOGO_SIGN_IDENTITY" "$image"
  xcrun notarytool submit "$image" --keychain-profile "$profile" --wait
  xcrun stapler staple "$image"
  xcrun stapler validate "$image"
fi
hdiutil verify "$image"
mv "$image" target/packages/
cd target/packages
shasum -a 256 "$name.dmg" > "$name.dmg.sha256"
shasum -a 256 -c "$name.dmg.sha256"
