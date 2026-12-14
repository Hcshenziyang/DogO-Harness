#!/bin/zsh
# Use temporary databases and loopback servers. Optional suites use the caller's test flags.
set -euo pipefail
cd "${0:A:h:h}"
if [[ -x target/toolchain/rust/bin/cargo && -x target/toolchain/rust/bin/rustc ]]; then
  export PATH="$PWD/target/toolchain/rust/bin:$PATH"
  export CARGO_HOME="$PWD/target/toolchain/cargo"
fi
printf 'Browser tests: %s. Live oMLX: %s. Test Keychain: %s.\n' \
  "${DOGO_BROWSER_TESTS:-0}" "${TEST_OMLX_MODEL:-off}" "${TEST_MCP_KEYCHAIN:-0}"
cargo test --locked
./desktop/build.sh
codesign --verify --strict DogO.app/Contents/MacOS/dogoharness
codesign --verify --strict DogO.app
swiftc -module-cache-path target/desktop-swift-cache \
    desktop/Models.swift desktop/MCPProfile.swift desktop/Service.swift desktop/Workspace.swift \
    tests/Desktop.swift -o target/desktop-tests
target/desktop-tests
