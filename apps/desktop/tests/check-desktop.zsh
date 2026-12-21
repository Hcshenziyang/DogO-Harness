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
if [[ ${DOGO_NATIVE_AX:-0} == 1 ]]; then export DOGO_BUILD=full; fi
./apps/desktop/build.sh
# Markdown 记忆和旧协作草稿回归需要完整服务，单独编译，保留日常应用的最小装配。
cargo build --locked -p dogoharness --target-dir target
test_service="$PWD/target/debug/dogoharness"
python3 apps/server/tests/documents_cli.py "$test_service"
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/Sources/Markdown/MarkdownParser.swift apps/desktop/tests/Markdown.swift -o target/markdown-tests
target/markdown-tests target/desktop-build/Contents/Resources
codesign --verify --strict target/desktop-build/Contents/MacOS/dogoharness
codesign --verify --strict target/desktop-build
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/Plugins/ClientFeatures.swift apps/desktop/Sources/Plugins/PluginRegistry.swift apps/desktop/Sources/Core/Models.swift apps/desktop/Sources/Core/ImageAttachment.swift apps/desktop/Sources/Settings/SkillTemplates.swift apps/desktop/Sources/Settings/MCPProfile.swift apps/desktop/Sources/Core/Service.swift apps/desktop/Sources/Core/Workspace.swift \
    apps/desktop/tests/Desktop.swift -o target/desktop-tests
DOGO_TEST_SERVICE="$test_service" target/desktop-tests
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/Plugins/ClientFeatures.swift apps/desktop/Sources/Plugins/PluginRegistry.swift apps/desktop/tests/ClientFeaturesTests.swift -o target/client-features-tests
target/client-features-tests
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/App/DesktopLayout.swift apps/desktop/Sources/Inspector/InspectorDrafts.swift apps/desktop/tests/DesktopLayoutTests.swift -o target/desktop-layout-tests
target/desktop-layout-tests
if [[ ${DOGO_NATIVE_AX:-0} == 1 ]]; then
  swiftc -module-cache-path target/desktop-swift-cache apps/desktop/tests/NativeFlow.swift -o target/dogo-flow-ax
  python3 apps/desktop/tests/native_flow.py
fi
if [[ ${TEST_CHATGPT_CODING:-0} == 1 ]]; then
  python3 apps/server/tests/live_coding.py "$test_service"
fi
