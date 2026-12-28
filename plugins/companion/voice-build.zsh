#!/bin/zsh
set -eu
cd "$(dirname "$0")/../.."
assets="$PWD/target/companion-voice"
lib="$assets/sherpa-onnx-v2.0.4-osx-arm64-static-lib/lib"
clang++ -std=c++17 -O2 -mmacosx-version-min=14.0 -I "$assets" plugins/companion/Voice.cpp "$lib"/*.a \
  -framework CoreML -framework Foundation -framework Accelerate -framework CoreAudio \
  -framework AudioToolbox -framework CoreVideo -framework IOKit -framework CoreMedia \
  -framework CoreFoundation -framework Metal -o "$assets/CitrusVoice"
