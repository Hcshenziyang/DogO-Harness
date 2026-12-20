#!/bin/zsh
# 只运行发布目录里的服务。测试自行建立临时数据库、项目和本地模型端点。
set -euo pipefail
if (( $# != 2 )); then
  print -u2 '用法：zsh scripts/verify-profiles.zsh Minimal目录 Full目录'
  exit 2
fi
minimal=${1:a}
full=${2:a}
cd "${0:A:h:h}"
for dist in "$minimal" "$full"; do
  (
    cd "$dist"
    codesign --verify --deep --strict DogO.app
    grep '  DogO.app/Contents/MacOS/' build.txt | shasum -a 256 -c -
    test -s cargo-tree.txt
    test -s swift-sources.txt
  )
done
grep -qx 'profile=minimal' "$minimal/build.txt"
grep -qx 'cargo_flags=--no-default-features' "$minimal/build.txt"
grep -Fqx 'const packaged = [];' "$minimal/web/plugins.js"
if [[ -e "$minimal/web/plugins" ]] || grep -q '^plugins/' "$minimal/swift-sources.txt"; then
  print -u2 '最小构建混入插件'
  exit 1
fi
grep -qx 'profile=full' "$full/build.txt"
for entry in plugins/*/server.rs; do
  name=${entry:h:t}
  grep -Eq -- "--features $name( |$)" "$full/build.txt"
done
for file in plugins/*/desktop/*.swift; do
  grep -Fqx "$file" "$full/swift-sources.txt"
done
for file in plugins/*/web/*.{js,css}; do
  cmp "$file" "$full/web/plugins/${file:t}"
done
service=DogO.app/Contents/MacOS/dogoharness
for dist in "$minimal" "$full"; do
  python3 -B apps/server/tests/plugins_flow.py "$dist/$service"
  # 同一组 C1–C6 既验证物理移除，也验证全量构建的关闭状态。
  python3 -B apps/server/tests/minimal_acceptance.py "$dist/$service" "$full/$service"
  if [[ ${DOGO_BROWSER_TESTS:-0} == 1 ]]; then
    DOGO_TEST_WEB_ROOT="$dist/web" node apps/web/tests/minimal_client.cjs
  fi
done
python3 -B apps/server/tests/optional_flow.py "$full/$service"
python3 -B apps/server/tests/restart_flow.py "$full/$service"
python3 -B apps/server/tests/restart_flow.py "$full/$service" --checked
python3 -B apps/server/tests/plugin_matrix.py --binary "$full/$service"
