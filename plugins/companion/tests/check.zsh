#!/bin/zsh
# 默认只跑离线逻辑测试。语音回环使用合成音，联网地址只允许本机的 oMLX。
set -euo pipefail
cd "${0:A:h:h:h:h}"
mode=${1:-offline}
case "$mode" in
  offline|--voice|--local) ;;
  *) echo "用法：zsh plugins/companion/tests/check.zsh [--voice|--local]" >&2; exit 2 ;;
esac
app="$PWD/target/DogO 小柚.app"
if [[ "$mode" != offline && ! -x "$app/Contents/MacOS/CitrusVoice" ]]; then
  echo '请先构建含语音资源的小柚体验包。' >&2
  exit 1
fi
mkdir -p target/desktop-swift-cache
qa=$(mktemp -d "${TMPDIR:-/tmp}/DogO-Companion.XXXXXXXX")
trap 'rm -rf "$qa"' EXIT
swiftc -j 4 -module-cache-path target/desktop-swift-cache -target "$(uname -m)-apple-macosx14.0" \
  apps/desktop/Sources/Core/{Models,ImageAttachment,Service,PipeTransport,ComputerSession,WindowOperations,Workspace,ChatAssistance}.swift \
  apps/desktop/Sources/Settings/{SkillTemplates,MCPProfile}.swift \
  plugins/companion/{CompanionBrain,CompanionAudio,CompanionBook,CompanionWorkspace,CompanionController}.swift \
  plugins/companion/tests/CompanionTests.swift -o "$qa/companion-tests"
mkdir "$qa/workspace"
run=(/usr/bin/env -i PATH=/usr/bin:/bin LANG=zh_CN.UTF-8 HOME="$qa" TMPDIR="$qa/" DOGO_DATA_DIR="$qa"
  DOGO_DB_PATH="$qa/test.sqlite3" DOGO_DEFAULT_WORKSPACE="$qa/workspace" DOGO_CHATGPT_DIR="$qa/auth")
case "$mode" in
  offline) "${run[@]}" "$qa/companion-tests" ;;
  --voice) "${run[@]}" "$qa/companion-tests" "$app" ;;
  --local)
    "${run[@]}" DOGO_RUN_LOCAL_CHAT=1 DOGO_OMLX_PORT="${DOGO_OMLX_PORT:-8000}" \
      DOGO_OMLX_MODEL="${DOGO_OMLX_MODEL:-qwen3.5-4b-local}" "$qa/companion-tests" "$app"
    ;;
esac
