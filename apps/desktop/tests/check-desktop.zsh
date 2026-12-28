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
swiftc -module-cache-path target/desktop-swift-cache apps/desktop/Sources/App/Theme.swift \
    apps/desktop/Sources/Markdown/*.swift apps/desktop/tests/MarkdownSelection.swift -o target/markdown-selection-tests
target/markdown-selection-tests target/desktop-build/Contents/Resources
codesign --verify --strict target/desktop-build/Contents/MacOS/dogoharness
codesign --verify --strict target/desktop-build
desktop_sources=(
    apps/desktop/Sources/Core/{Models,ImageAttachment,Service,PipeTransport,ComputerSession,WindowOperations,Workspace,ChatAssistance}.swift
    apps/desktop/Sources/Settings/{SkillTemplates,MCPProfile}.swift
)
swiftc -module-cache-path target/desktop-swift-cache "${desktop_sources[@]}" \
    apps/desktop/tests/Desktop.swift -o target/desktop-tests
DOGO_TEST_SERVICE="$PWD/target/desktop-build/Contents/MacOS/dogoharness" target/desktop-tests
if [[ -f plugins/conversation-tree/BranchTree.swift ]]; then
    swiftc -D DOGO_BRANCHES -module-cache-path target/desktop-swift-cache "${desktop_sources[@]}" \
        apps/desktop/Sources/App/Theme.swift plugins/conversation-tree/{BranchActions,BranchLayout,BranchTranscript,BranchTree,BranchComparison,Checkpoint}.swift \
        apps/desktop/tests/BranchTreeTests.swift -o target/branch-tree-tests
    python3 apps/server/tests/local_data.py target/desktop-build/Contents/MacOS/dogoharness target/branch-tree-tests
fi
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/App/DesktopLayout.swift apps/desktop/tests/DesktopLayoutTests.swift -o target/desktop-layout-tests
target/desktop-layout-tests
if [[ ${DOGO_BUILD:-standard} != minimal && -f plugins/collaboration/Room.swift ]]; then
    swiftc -module-cache-path target/desktop-swift-cache "${desktop_sources[@]}" \
        plugins/collaboration/{Room,RoomController}.swift apps/desktop/tests/CollaborationTests.swift -o target/collaboration-tests
    python3 -B apps/server/tests/collaboration.py target/desktop-build/Contents/MacOS/dogoharness target/collaboration-tests
    swiftc -module-cache-path target/desktop-swift-cache "${desktop_sources[@]}" \
        plugins/collaboration/{Room,RoomController,ProjectTask,ProjectController}.swift \
        apps/desktop/tests/ProjectRoomTests.swift -o target/project-room-tests
    python3 -B apps/server/tests/project_rooms.py target/desktop-build/Contents/MacOS/dogoharness target/project-room-tests
fi
if [[ ${DOGO_NATIVE_AX:-0} == 1 ]]; then
  swiftc -module-cache-path target/desktop-swift-cache apps/desktop/tests/NativeFlow.swift -o target/dogo-flow-ax
  python3 apps/desktop/tests/native_flow.py
fi

if [[ ${DOGO_WINDOW_AX:-0} == 1 ]]; then
  swiftc -D WINDOW_CHAT -module-cache-path target/desktop-swift-cache "${desktop_sources[@]}" \
    apps/desktop/tests/WindowOperationsSmoke.swift -o target/window-chat-smoke
  python3 apps/desktop/tests/window_chat.py target/desktop-build/Contents/MacOS/dogoharness
fi
