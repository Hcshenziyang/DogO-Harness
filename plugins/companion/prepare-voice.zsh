#!/bin/zsh
# 只在显式构建小柚体验版时使用。所有依赖位于忽略的 target 下，校验后再解包。
set -eu
cd "${0:A:h:h:h}"
mkdir -p target/companion-voice
cd target/companion-voice
fetch_voice_bundle() {
  local release="$1" item="$2" hash="$3" archive="$2.tar.bz2"
  if [[ -f "$item/.verified-$hash" ]]; then return; fi
  if [[ ! -f "$archive" ]]; then
    curl -fsSL -C - --proto '=https' --proto-redir '=https' --max-time 1800 --retry 2 \
      "https://github.com/k2-fsa/sherpa-onnx/releases/download/$release/$archive" -o "$archive.part"
    mv "$archive.part" "$archive"
  fi
  echo "$hash  $archive" | shasum -a 256 -c -
  tar -xjf "$archive"
  touch "$item/.verified-$hash"
}

fetch_voice_bundle v2.0.4 sherpa-onnx-v2.0.4-osx-arm64-static-lib 9ad41dac6b0dec78a6750a494eb596c9eadce91e0f232bfe1b361b1ced7cd25e
fetch_voice_bundle asr-models sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17 7d1efa2138a65b0b488df37f8b89e3d91a60676e416f515b952358d83dfd347e
fetch_voice_bundle tts-models kokoro-multi-lang-v1_1 6875844c082121da6e448dcb1e7f22f579042589e48611907a7d4913e88bed62

fetch_voice_header() {
  if [[ ! -f "$2" ]]; then
    curl -fsSL --proto '=https' --proto-redir '=https' --max-time 90 --retry 2 \
      "https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/v2.0.4/$1" -o "$2"
  fi
  echo "$3  $2" | shasum -a 256 -c -
}
fetch_voice_header sherpa-onnx/c-api/c-api.h c-api.h 584fab7e0a2e5efc2655fcf181f5949bf2fb506fbec0994c042cdf57b3ed277b
fetch_voice_header LICENSE SherpaLicense cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30
