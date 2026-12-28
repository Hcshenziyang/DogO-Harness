// 独立的本机推理进程。输入仅从 stdin 读取，输出为单声道 WAV 或 UTF-8，不落录音文件。
#include "c-api.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

// 留下自然的换气，收短模型在标点两侧生成的长静音。
static std::vector<int16_t> samples(const SherpaOnnxGeneratedAudio *audio) {
  const int frame = audio->sample_rate / 100;
  std::vector<int16_t> pcm;
  int quiet = 0;
  for (int at = 0; at < audio->n; at += frame) {
    int end = std::min(at + frame, audio->n);
    float peak = 0;
    for (int i = at; i < end; ++i) peak = std::max(peak, std::abs(audio->samples[i]));
    if (peak < .008f) { ++quiet; continue; }
    int keep = std::min(quiet, pcm.empty() ? 4 : 30);
    for (int i = at - keep * frame; i < end; ++i)
      pcm.push_back(static_cast<int16_t>(std::clamp(audio->samples[i], -1.f, 1.f) * 32767));
    quiet = 0;
  }
  pcm.resize(pcm.size() + frame * 9);
  return pcm;
}

static int speak(int speaker, float speed) {
  char text[8193] = {};
  size_t count = std::fread(text, 1, sizeof(text), stdin);
  if (!count || count >= sizeof(text) || speaker < 3 || speaker > 57 ||
      !std::isfinite(speed) || speed < .7f || speed > 1.4f) return 2;
  SherpaOnnxOfflineTtsConfig cfg{};
  auto &k = cfg.model.kokoro;
  k.model = "model.onnx";
  k.tokens = "tokens.txt";
  k.voices = "voices.bin";
  k.lexicon = "lexicon-zh.txt,lexicon-us-en.txt";
  k.length_scale = 1;
  cfg.model.num_threads = 3;
  cfg.model.provider = "cpu";
  cfg.rule_fsts = "phone-zh.fst,date-zh.fst,number-zh.fst";
  cfg.max_num_sentences = 1;
  cfg.silence_scale = .85f;
  auto tts = SherpaOnnxCreateOfflineTts(&cfg);
  if (!tts) return 3;
  SherpaOnnxGenerationConfig generation{};
  generation.speed = speed;
  generation.sid = speaker;
  generation.silence_scale = .85f;
  auto audio = SherpaOnnxOfflineTtsGenerateWithConfig(tts, text, &generation, nullptr, nullptr);
  if (!audio || audio->n <= 0 || audio->sample_rate <= 0) return 4;
  auto pcm = samples(audio);
  const uint32_t bytes = pcm.size() * 2, hz = audio->sample_rate;
  auto word = [](uint32_t n) { std::fwrite(&n, 4, 1, stdout); };
  std::fwrite("RIFF", 1, 4, stdout); word(36 + bytes);
  std::fwrite("WAVEfmt ", 1, 8, stdout); word(16); word(0x00010001);
  word(hz); word(2 * hz); word(0x00100002);
  std::fwrite("data", 1, 4, stdout); word(bytes);
  const bool ok = std::fwrite(pcm.data(), 2, pcm.size(), stdout) == pcm.size()
                  && std::fflush(stdout) == 0 && !std::ferror(stdout);
  SherpaOnnxDestroyOfflineTtsGeneratedAudio(audio);
  SherpaOnnxDestroyOfflineTts(tts);
  return ok ? 0 : 6;
}

static int listen(int hz) {
  if (hz < 8000 || hz > 192000) return 2;
  std::vector<float> pcm;
  float buffer[8192];
  while (size_t n = std::fread(buffer, sizeof(float), 8192, stdin)) {
    if (pcm.size() + n > static_cast<size_t>(hz) * 65) return 2;
    pcm.insert(pcm.end(), buffer, buffer + n);
  }
  if (pcm.empty()) return 2;
  SherpaOnnxOfflineRecognizerConfig cfg{};
  cfg.feat_config.sample_rate = 16000;
  cfg.feat_config.feature_dim = 80;
  cfg.model_config.sense_voice.model = "model.int8.onnx";
  cfg.model_config.sense_voice.language = "auto";
  cfg.model_config.sense_voice.use_itn = 1;
  cfg.model_config.tokens = "tokens.txt";
  cfg.model_config.num_threads = 3;
  cfg.model_config.provider = "cpu";
  cfg.decoding_method = "greedy_search";
  auto engine = SherpaOnnxCreateOfflineRecognizer(&cfg);
  if (!engine) return 3;
  auto stream = SherpaOnnxCreateOfflineStream(engine);
  if (!stream) return 4;
  SherpaOnnxAcceptWaveformOffline(stream, hz, pcm.data(), static_cast<int>(pcm.size()));
  SherpaOnnxDecodeOfflineStream(engine, stream);
  auto result = SherpaOnnxGetOfflineStreamResult(stream);
  if (!result || !result->text) return 5;
  std::fputs(result->text, stdout);
  SherpaOnnxDestroyOfflineRecognizerResult(result);
  SherpaOnnxDestroyOfflineStream(stream);
  SherpaOnnxDestroyOfflineRecognizer(engine);
  return 0;
}

int main(int argc, char **argv) {
  if (argc == 4 && !std::strcmp(argv[1], "speak"))
    return speak(std::atoi(argv[2]), std::atof(argv[3]));
  if (argc == 3 && !std::strcmp(argv[1], "listen")) return listen(std::atoi(argv[2]));
  return 1;
}
