#!/bin/zsh
# 测试进程、数据库、窗口和模型全部隔离，退出时清理临时数据。
set -euo pipefail
cd "${0:A:h:h:h:h}"
mkdir -p target/desktop-swift-cache
tmp=$(mktemp -d "$PWD/target/performance.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
cargo build --locked --release -p dogoharness
cp target/release/dogoharness "$tmp/service"
cp resources/vendor/markdown-it.min.js apps/desktop/Sources/Markdown/MarkdownBlocks.js "$tmp/"
swiftc -O -j 4 -D DOGO_BENCHMARK -D DOGO_BRANCHES -D DOGO_COLLABORATION \
  -target "$(uname -m)-apple-macosx14.0" -module-cache-path target/desktop-swift-cache \
  apps/desktop/Sources/**/*.swift plugins/conversation-tree/*.swift plugins/collaboration/*.swift \
  apps/desktop/tests/Performance.swift -o "$tmp/client"
python3 -B apps/server/tests/performance.py "$tmp/service" --client "$tmp/client" "$@"
