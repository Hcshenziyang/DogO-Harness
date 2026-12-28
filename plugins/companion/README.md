# 小柚 · 可选的桌面助理

**默认禁用。** 标准版、精简版和协作室版都不编译小柚，也不包含她的模型、麦克风权限或界面。只有显式构建独立体验版时，桌面端才加载这个插件。插件只用现有的工作区状态、会话和任务接口。

## 独立体验版

在仓库根目录运行以下命令。需要 macOS 的开发工具和已启动的本机 oMLX。

```sh
DOGO_BUILD=companion zsh apps/desktop/build.sh
open "target/DogO 小柚.app"
```

体验版使用独立的应用标识和 `~/Library/Application Support/DogO-Xiaoyou`，不会导入正式版账号、会话或设置。可用 `DOGO_COMPANION_HOME` 指定独立的绝对测试路径。小柚通过本机回环地址访问 oMLX，默认使用 8000 端口，可用 `DOGO_OMLX_PORT` 指定其他端口。个人会话优先选用可用的小模型，可在「陪伴设置」中切换。

Apple 芯片版首次构建会从 [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx/releases) 下载语音依赖并校验 SHA-256，缓存放在 `target/companion-voice`。语音合成使用 [Kokoro](https://huggingface.co/hexgrad/Kokoro-82M-v1.1-zh) 的预设音色，语音识别使用 [SenseVoice](https://github.com/FunAudioLLM/SenseVoice)。可在构建时指定 `DOGO_COMPANION_VOICE=0` 跳过下载，只使用系统朗读。Intel 机型默认只用系统朗读。

## 交互和数据范围

- 右侧面板可以收起。小柚根据项目切换、附件状态、任务完成及待审批等应用内事件提供建议，可调低频率、暂时静音或关闭主动提醒。没有全屏采集或全局键盘监听。
- 「记住，我喜欢先听结论」会写入本地记忆本。其他偏好建议须确认后才保存。可以编辑或删除记忆，并单独清空聊天记录。小柚保留最近 120 条消息，记忆本最多 48 条，文件在体验目录的 `Companion/companion.json`，以明文保存。
- 纠正小柚或让她复盘时，她会结合最近的交流提出改进建议。「看这一轮」先展示当前主会话的摘录，点发送后仅用该摘录和本次问题分析。摘录原文不会自动加入后续对话上下文。
- 点「交给 Agent」或输入「让 Agent 帮我核对文件」可预览任务。确认前可以修改正文、目标助手、会话和权限，默认只读。目标助手会使用目标会话已有上下文和自己的模型配置。若为远端模型，确认的任务会发给该模型服务。不会自动附上主输入框草稿、个人记忆或录音。
- 点麦克风可听写，点「语音聊天」可在本地识别后直接发送给小柚。停止、收起或离开应用会关麦。语音识别使用内存里的音频，不写入录音文件。已发送的文字按聊天记录保存。

## 验证

```sh
# 逻辑测试，无需模型或体验包
zsh plugins/companion/tests/check.zsh
# 用体验包内的合成音频检验识别和中断，无需麦克风
zsh plugins/companion/tests/check.zsh --voice
# 另用本机模型和临时数据库验证记忆、复盘、任务确认和会话隔离
DOGO_OMLX_MODEL=qwen3.5-4b-local zsh plugins/companion/tests/check.zsh --local
```

[原画及提示词](Assets/Artwork.md) 随源码保存。交互设计调研参考了 [AIRI](https://github.com/moeru-ai/airi) 和 [Open-LLM-VTuber](https://github.com/Open-LLM-VTuber/Open-LLM-VTuber)。
