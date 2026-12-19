#!/bin/zsh
# Use temporary databases and loopback servers. Optional suites use the caller's test flags.
set -euo pipefail
cd "${0:A:h:h:h:h}"
if [[ -x target/toolchain/rust/bin/cargo && -x target/toolchain/rust/bin/rustc ]]; then
  export PATH="$PWD/target/toolchain/rust/bin:$PATH"
  export CARGO_HOME="$PWD/target/toolchain/cargo"
fi
printf 'Browser tests: %s. Live oMLX: %s. Test Keychain: %s.\n' \
  "${DOGO_BROWSER_TESTS:-0}" "${TEST_OMLX_MODEL:-off}" "${TEST_MCP_KEYCHAIN:-0}"
# 单独编译可发现被主程序 HTTP 特性或 Tokio 特性掩盖的依赖。
cargo run --locked -p dogo-agent --example two_tools
python3 resources/tests/resources_test.py
cargo test --locked --workspace
if [[ ${DOGO_BROWSER_TESTS:-0} == 1 ]]; then
  node apps/web/tests/minimal_client.cjs
fi
./apps/desktop/build.sh
python3 apps/server/tests/documents_cli.py DogO.app/Contents/MacOS/dogoharness
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/MarkdownParser.swift apps/desktop/tests/Markdown.swift -o target/markdown-tests
target/markdown-tests DogO.app/Contents/Resources
codesign --verify --strict DogO.app/Contents/MacOS/dogoharness
codesign --verify --strict DogO.app
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/ClientFeatures.swift apps/desktop/PluginRegistry.swift apps/desktop/Models.swift apps/desktop/SkillTemplates.swift apps/desktop/MCPProfile.swift apps/desktop/Service.swift apps/desktop/Workspace.swift \
    apps/desktop/tests/Desktop.swift -o target/desktop-tests
target/desktop-tests
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/ClientFeatures.swift apps/desktop/tests/ClientFeaturesTests.swift -o target/client-features-tests
target/client-features-tests
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/DesktopLayout.swift apps/desktop/InspectorDrafts.swift apps/desktop/tests/DesktopLayoutTests.swift -o target/desktop-layout-tests
target/desktop-layout-tests
if [[ ${DOGO_NATIVE_AX:-0} == 1 ]]; then
  swiftc -module-cache-path target/desktop-swift-cache apps/desktop/tests/NativeFlow.swift -o target/dogo-flow-ax
  python3 apps/desktop/tests/native_flow.py
fi
if [[ ${TEST_CHATGPT_CODING:-0} == 1 ]]; then
  python3 apps/server/tests/live_coding.py DogO.app/Contents/MacOS/dogoharness
fi
