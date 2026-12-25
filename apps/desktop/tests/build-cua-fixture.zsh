#!/bin/zsh
# Build isolated AppKit test windows; never launch them or change system permissions.
set -eu
cd "${0:A:h:h:h:h}"
mkdir -p target
stage=$(mktemp -d "$PWD/target/cua-driver-fixture.XXXXXXXX")
swiftc -target "$(uname -m)-apple-macosx14.0" \
    -module-cache-path "$PWD/target/desktop-swift-cache" \
    apps/desktop/tests/CuaDriverFixture.swift -o "$stage/fixture"
for role in target foreground; do
    app="$stage/DogO Cua $role.app"
    mkdir -p "$app/Contents/MacOS"
    cp "$stage/fixture" "$app/Contents/MacOS/fixture"
    cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.dogo.tests.cua-fixture.$role</string>
<key>CFBundleName</key><string>DogO Cua $role</string>
<key>CFBundleExecutable</key><string>fixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>DogOFixtureRole</key><string>$role</string>
</dict></plist>
EOF
    plutil -lint "$app/Contents/Info.plist" >/dev/null
    codesign --force --sign - "$app"
    codesign --verify --deep --strict "$app"
done
printf '%s\n' "$stage"
