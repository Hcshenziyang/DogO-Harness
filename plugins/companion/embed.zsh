#!/bin/zsh
# 体验版专用的资源和授权描述。标准 DogO 不嵌入引擎、模型或麦克风权限。
set -eu
app="$1"
shift
dest="$app/Resources/Companion"
mkdir -p "$dest"
cp plugins/companion/Assets/Xiaoyou.png "$dest/"
/usr/libexec/PlistBuddy -c 'Set :CFBundleIdentifier dev.dogoharness.xiaoyou.preview' \
  -c 'Set :CFBundleName DogO 小柚' -c 'Add :CFBundleDisplayName string DogO 小柚' "$app/Info.plist"

if [[ "$(uname -m)" != arm64 || "${DOGO_COMPANION_VOICE:-1}" == 0 ]]; then
  echo '使用系统语音，不启用麦克风。'
  exit 0
fi

zsh plugins/companion/prepare-voice.zsh
zsh plugins/companion/voice-build.zsh
cache="$PWD/target/companion-voice"
voice="$cache/kokoro-multi-lang-v1_1"
hearing="$cache/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
mkdir -p "$dest/Voice" "$dest/Hearing"
cp "$voice"/{model.onnx,voices.bin,tokens.txt,lexicon-zh.txt,lexicon-us-en.txt,phone-zh.fst,date-zh.fst,number-zh.fst,LICENSE,README.md} "$dest/Voice/"
cp "$hearing"/{model.int8.onnx,tokens.txt,LICENSE,README.md} "$dest/Hearing/"
cp "$cache/SherpaLicense" "$dest/"
cp "$cache/CitrusVoice" "$app/MacOS/CitrusVoice"
codesign --force --sign "$@" --identifier dev.dogoharness.xiaoyou.voice "$app/MacOS/CitrusVoice"
(
  cd "$dest/Voice"
  printf '嗨，我是小柚。你先忙，想找人聊聊的时候，叫我就好啦。' | \
    "$app/MacOS/CitrusVoice" speak 3 1.08 > "$cache/Hello.wav"
)
test -s "$cache/Hello.wav"
cp "$cache/Hello.wav" "$dest/"
/usr/libexec/PlistBuddy -c 'Add :NSMicrophoneUsageDescription string 小柚只在你打开麦克风或语音聊天时听你说话。语音在本机转成文字，不保存录音。' "$app/Info.plist"
