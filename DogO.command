#!/bin/zsh
set -eu
cd "${0:A:h}"
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin:$PATH"
if [[ ! -x target/toolchain/rust/bin/cargo || ! -x target/toolchain/rust/bin/rustc ]] && { ! command -v cargo >/dev/null || ! command -v rustc >/dev/null; }; then
  echo "正在安装 Rust 和 Cargo…"
  brew install rust
fi
./apps/desktop/build.sh
DOGO_INSTALL_DIR=/Applications ./apps/desktop/install.sh
open --env "DOGO_MODEL_CAPABILITIES=$PWD/model-capabilities.json" /Applications/DogO.app
