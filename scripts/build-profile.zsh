#!/bin/zsh
# 在不含用户配置、数据库或旧 target 的副本里构建两个客户端和内置服务。
set -euo pipefail
if (( $# != 2 )) || [[ "$1" != minimal && "$1" != full ]]; then
  print -u2 '用法：zsh scripts/build-profile.zsh minimal|full 新输出目录'
  exit 2
fi
export DOGO_BUILD="$1"
dest=${2:a}
[[ -n "$2" && ! -e "$dest" && ! -L "$dest" ]] || { print -u2 "需要不存在的输出目录：$dest"; exit 2; }
cd "${0:A:h:h}"
if [[ -x target/toolchain/rust/bin/cargo && -x target/toolchain/rust/bin/rustc ]]; then
  export PATH="$PWD/target/toolchain/rust/bin:$PATH"
  export CARGO_HOME="$PWD/target/toolchain/cargo"
fi
scratch=$(mktemp -d "${TMPDIR:-/tmp}/dogo-build.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
mkdir -p "$scratch/src" "$scratch/dist"
inputs=(Cargo.toml Cargo.lock crates apps/server apps/desktop apps/web/public resources/build_assets.py resources/vendor resources/templates extensions)
if [[ "$DOGO_BUILD" == full ]]; then inputs+=(plugins); fi
rsync -aR --exclude='.env*' --exclude='*.sqlite*' --exclude='*.db*' --exclude='*.app' \
  --exclude='apps/server/src/plugins/probe.rs' --exclude=target --exclude=__pycache__ --exclude=node_modules --exclude=.DS_Store \
  "${inputs[@]}" "$scratch/src/"
commit=$(git rev-parse HEAD 2>/dev/null || print unknown)
cd "$scratch/src"
# 指纹覆盖实际源码副本，未提交的工作区变更也参与标识。
python3 -B - "$commit" > ../dist/build.txt <<'PY'
import hashlib, os, sys
from pathlib import Path
digest = hashlib.sha256()
for path in sorted(Path(".").rglob("*")):
    if path.is_symlink():
        raise SystemExit(f"构建输入不接受符号链接 {path}")
    if path.is_file():
        digest.update(str(path).encode() + b"\0" + hashlib.sha256(path.read_bytes()).digest())
print("profile=" + os.environ["DOGO_BUILD"])
print("release=" + os.environ.get("DOGO_RELEASE", "0"))
print("revision=" + sys.argv[1])
print("source_sha256=" + digest.hexdigest())
PY
{
  cargo --version
  rustc --version
  swiftc --version
} >> ../dist/build.txt
server_flags=(--no-default-features)
for entry in plugins/*/server.rs(N); do
  server_flags+=(--features "${entry:h:t}")
done
print -r -- "cargo_flags=${server_flags[*]}" >> ../dist/build.txt
print -rl -- apps/desktop/Sources/**/*.swift plugins/*/desktop/*.swift(N) > ../dist/swift-sources.txt
cargo tree --locked -p dogoharness --edges normal "${server_flags[@]}" > ../dist/cargo-tree.txt
zsh apps/desktop/build.sh
python3 -B resources/build_assets.py web ../dist/web
mv target/desktop-build ../dist/DogO.app
cd ../dist
codesign --verify --strict DogO.app
shasum -a 256 DogO.app/Contents/MacOS/{DogO,dogoharness} >> build.txt
mkdir -p "${dest:h}"
mkdir "$dest"
rsync -a ./ "$dest/"
print -r -- "已构建 $DOGO_BUILD  $dest"
