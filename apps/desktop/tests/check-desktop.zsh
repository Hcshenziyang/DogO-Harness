#!/bin/zsh
# Use temporary databases and loopback servers. Optional suites use the caller's test flags.
set -euo pipefail
cd "${0:A:h:h:h:h}"
if [[ -x target/toolchain/rust/bin/cargo && -x target/toolchain/rust/bin/rustc ]]; then
  export PATH="$PWD/target/toolchain/rust/bin:$PATH"
  export CARGO_HOME="$PWD/target/toolchain/cargo"
fi
# 单独编译可发现被主程序 HTTP 特性或 Tokio 特性掩盖的依赖。
cargo run --locked -p dogo-agent --example two_tools
python3 resources/tests/resources_test.py
cargo test --locked --workspace
./apps/desktop/build.sh
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/Sources/Markdown/MarkdownParser.swift apps/desktop/tests/Markdown.swift -o target/markdown-tests
target/markdown-tests target/desktop-build/Contents/Resources
codesign --verify --strict target/desktop-build/Contents/MacOS/dogoharness
codesign --verify --strict target/desktop-build
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/Core/Models.swift apps/desktop/Sources/Core/ImageAttachment.swift apps/desktop/Sources/Settings/SkillTemplates.swift apps/desktop/Sources/Settings/MCPProfile.swift apps/desktop/Sources/Core/Service.swift apps/desktop/Sources/Core/Workspace.swift \
    apps/desktop/tests/Desktop.swift -o target/desktop-tests
DOGO_TEST_SERVICE="$PWD/target/desktop-build/Contents/MacOS/dogoharness" target/desktop-tests
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/App/DesktopLayout.swift apps/desktop/tests/DesktopLayoutTests.swift -o target/desktop-layout-tests
target/desktop-layout-tests
if [[ ${DOGO_NATIVE_AX:-0} == 1 ]]; then
  swiftc -module-cache-path target/desktop-swift-cache apps/desktop/tests/NativeFlow.swift -o target/dogo-flow-ax
  python3 apps/desktop/tests/native_flow.py
fi
