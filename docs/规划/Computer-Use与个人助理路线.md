# Computer Use 与个人助理路线

状态：**先做 macOS 窗口操作，个人助理后做。** DogO 已接入按助手授权的自动窗口操作，使用内置辅助功能 API；Cua Driver 仅保留作兼容性对照，见 [Cua Driver 测试与内置实现](Cua-Driver接入与测试.md)。下文关于驱动的比较和接入阶段为历史选型与备选，不代表当前依赖。

## 目标：用户继续用电脑，DogO 操作指定窗口

第一版只承诺经过验证的「本机后台」动作：在用户正操作另一个应用时，DogO 读取指定窗口、操作明确的控件、确认结果，不抢前台，不移动真实鼠标，不把输入送到用户正在用的应用，也不借用全局剪贴板。能截图不等于能后台输入；后台不支持、目标发生变化或开始与用户争用时，停下来说明原因，**绝不自动回退到前台操作**。最小化、跨桌面及自绘控件单独测，不能从普通窗口的结果推导。

隔离浏览器或 VM 可以作为后续补充，解决更通用的视觉操作，但不是「在后台操作我已打开的本机窗口」的替代品。首版不做前台接管、锁屏操作、终端、系统授权弹窗、密码管理器或 DogO 自身的自动化。

## 开源候选：先接现成驱动，不重写 macOS 输入层

下表是上游文档和源码调研，不是 DogO 实测结果。引用固定到调研时的源码版本；许可证是上游仓库声明，发行前还需确认拟分发组件及依赖的许可证与签名要求。

| 候选 | 已查到的能力 | DogO 的选择 |
| --- | --- | --- |
| [BackgroundComputerUse](https://github.com/actuallyepic/background-computer-use/tree/52116acfe0f2f57174f5e0166881abe944cb6eeb) · MIT | **专做 macOS，作者明确称对标 Codex Computer Use。** 原生 Swift、macOS 14+、构建要求 Swift 6.2；支持窗口截图、辅助功能树和目标窗口操作。除示例的本地 HTTP 服务外，还直接提供 `BackgroundComputerUseKit` Swift 库。 | **源码参考**。与 Swift 桌面端契合，但上游维护停滞，不列为首轮默认产品依赖。若实测有明显优势且愿意接手维护，再考虑只在独立 helper 中引入 Swift 库。 |
| [iFurySt `open-computer-use`](https://github.com/iFurySt/open-computer-use/tree/9cd68cdb86) · MIT | README 明确受 Codex 启发，曾用 `open-codex-computer-use` 名称；macOS 14+、可直接走 MCP，不要求安装 ChatGPT。其 [PR #65](https://github.com/iFurySt/open-computer-use/pull/65) 有 macOS 27 下被遮挡 Chrome 的后台键盘自测，也描述了 Chromium/Electron/WebKit 的窗口激活状态问题。增强路径涉及私有系统 API。 | **与 Cua Driver 对照**：像 Codex、又能直接复用现有 MCP。必须先确认哪些动作在公开 API 路径可用；不能禁用有风险的回退就不接入。作者的 macOS 27 自测不能外推到 14。 |
| [Cua Driver](https://github.com/trycua/cua/tree/0c90e01d6f/libs/cua-driver) · MIT | 独立驱动支持 macOS 14+（不是要求 macOS 26+ 的 Cua Spaces）；提供本地 stdio MCP、后台动作、截图和文本模式，文档区分不同启动方式的系统权限归属。 | **后台操作与视觉的对照组**。复用其基准思路，比较实际干扰率、后台覆盖和工具限制。 |
| [Vercel `agent-desktop`](https://github.com/vercel-labs/agent-desktop/tree/433a9ca362) · Apache-2.0 | macOS 13+；控件引用操作默认不移动鼠标或抢焦点；支持按窗口 ID 选择和本地 stdio MCP。上游还有物理输入等工具。 | **辅助功能树基线**。用于衡量 Codex 风格驱动比纯结构化操作多覆盖哪些真实任务。 |
| [OpenClaw Peekaboo](https://github.com/openclaw/Peekaboo/tree/c28217dbb4) · MIT | 截屏、辅助功能、MCP 和部分定向后台动作；发布版要求 macOS 15+。 | 补充参考；不为它提高 DogO 当前的 macOS 14 最低版本。 |

[LCU](https://github.com/amontlabs/lcu) 和 [`codex-computer-use-mcp`](https://github.com/tmustier/codex-computer-use-mcp) 是另一类：开源的是适配层，macOS 执行仍依赖官方签名的 ChatGPT 组件。可以把官方 Codex/ChatGPT 的表现当参照，不把这些桥接当 DogO 的独立驱动。另有 [Mac Use](https://github.com/TheGuyWithoutH/mac-computer-use)，它对标的是 Codex 的工具接口；README 说明 `background-only` 可观察和修改部分可写字段，但需要点击或键盘时会停止，不能替代完整后台驱动。

[ChatGPT Computer Use](https://learn.chatgpt.com/docs/computer-use) 已公开支持 macOS 上有范围的后台任务，但未公开完整实现。借用其私有 broker 的社区封装不作为 DogO 产品依赖。Apple 的 [ScreenCaptureKit](https://developer.apple.com/documentation/screencapturekit) 可按窗口采集画面；这不提供后台输入保证。

## 接入成本与长期维护

| 项目 | macOS 相关源码 | 接入与维护判断 |
| --- | --- | --- |
| [BackgroundComputerUse](https://github.com/actuallyepic/background-computer-use/blob/52116acfe0f2f57174f5e0166881abe944cb6eeb/Package.swift) | 原生 Swift；SwiftPM 清单没有第三方包依赖，独立库与 HTTP 可执行入口分开。 | 接进 DogO 要做一个签名 helper 和薄适配层，原型不如直接接 MCP 快。只做 macOS 时，代码容易读懂和裁剪；但若采用，应把后续系统兼容修复按自维护估算。DogO 现有 SwiftUI 前端用 `swiftc` 构建，可单独加 helper 构建步骤，不迁移主应用或 Rust workspace。 |
| [iFurySt `open-computer-use`](https://github.com/iFurySt/open-computer-use/blob/9cd68cdb86/docs/ARCHITECTURE.md) | macOS 主线是 Swift；Windows/Linux 是 Go；Node.js REPL 属于可选的 Codex 集成，不是原生 macOS MCP 的必需依赖。 | **最快验证 DogO 的真实工具调用链**：复用原生 stdio MCP 和上游签名 App 的权限引导。长期维护不能只看语言：还需要理解它的 app agent、本地 socket 和输入兼容逻辑，不建议把整仓带过来。 |
| [Cua Driver](https://github.com/trycua/cua/tree/0c90e01d6f/libs/cua-driver/rust) | Rust 守护进程和平台实现；通过 Rust 绑定调用 macOS 框架；Python/TypeScript 是 SDK，不是运行独立 MCP 二进制的必需依赖。 | stdio 对接方便，适合当独立上游驱动。跨平台、绑定和 SDK 层较多；即使 DogO 后端也是 Rust，也不建议把整个 workspace 纳入 DogO，除非将来确有跨平台需求。 |
| [Vercel `agent-desktop`](https://github.com/vercel-labs/agent-desktop/tree/433a9ca362/crates/macos) | Rust workspace，macOS 有独立 crate 和 helper。 | MCP 原型接入方便。适合做后台辅助功能基线；若这条路径已覆盖首版需求，它也是比接入复杂视觉输入链更容易维护的交付选项。 |
| [Peekaboo](https://github.com/openclaw/Peekaboo/blob/c28217dbb4/Package.swift) | Swift/SwiftPM；拆出 `PeekabooAutomationKit`，依赖 AXorcist 等包。 | 有可复用的库，但整体项目更大。要区分库清单声明的 macOS 14 和发布版 CLI 的 macOS 15+，不能从前者推断发行包或具体动作在 14 上可用。 |

既然不以最短时间跑通为目标，先用 Cua Driver 验证后台覆盖和可控性，再接 DogO 的 MCP。`BackgroundComputerUseKit` 的代码结构便于裁剪，但不等于兼容性有人维护，暂作源码参考。发行版只固定、构建和分发所需驱动与适配层，不整仓 fork，也不新增对 npm 或常驻 HTTP 服务的依赖。DogO 自己管理窗口授权、停止和结果确认，后续可替换上游。签名身份、辅助功能与屏幕录制权限由实际发行构建验证。

真正的维护风险是操作系统或目标 App 更新后，动作失效或开始抢焦点，不是项目用了什么语言。公开 Accessibility/ScreenCaptureKit 是基础；如果可用覆盖必须依赖私有 API，先把它列为实验能力，不默认启用。用真机回归覆盖受支持系统、原生控件、Chromium 和 Electron；优先选择失败时能明确停住、可用小补丁修复的方案。

## 上游维护活跃度（2026-12-24）

按 GitHub 默认分支统计最近 30 天的提交，不用仓库 `pushed_at` 代替主分支更新。Cua 是多产品单仓，下表的 138 次只统计 `libs/cua-driver/rust/crates/platform-macos`，不能与其他项目的整仓提交数直接排名。发布日按 UTC；活跃不等于后台操作已经稳定。

| 项目 | 最近主分支提交 | 近 30 天提交 | 最近 GitHub Release | 对 DogO 的影响 |
| --- | --- | ---: | --- | --- |
| [Cua Driver](https://github.com/trycua/cua/commits/main/libs/cua-driver/rust/crates/platform-macos) | 12-24 | 138（仅 macOS 实现） | [`cua-driver-rs-v0.85.0`](https://github.com/trycua/cua/releases/tag/cua-driver-rs-v0.85.0)，12-23，预发布 | 多人持续维护，近期确实在修 macOS 窗口捕获、控件点击和权限；变动快，试验和分发都应锁版本。 |
| [iFurySt `open-computer-use`](https://github.com/iFurySt/open-computer-use/commits/main) | 12-12 | 22（整仓）；Swift 核心目录 8 | [`v1.1.7`](https://github.com/iFurySt/open-computer-use/releases/tag/v1.1.7)，12-10 | 近 90 天 120 次提交；近期增加窗口定位，也移除了虚拟显示器相关能力。活跃且有正式版，适合先接 DogO 的 MCP 做原型。 |
| [Vercel `agent-desktop`](https://github.com/vercel-labs/agent-desktop/commits/main) | 12-20 | 169（整仓）；macOS crate 61 | [`v1.4.1`](https://github.com/vercel-labs/agent-desktop/releases/tag/v1.4.1)，12-09 | 更新快，有实际 macOS 性能和权限改动；近 30 天 macOS crate 的 61 次提交归于同一位作者，维护较集中。 |
| [OpenClaw Peekaboo](https://github.com/openclaw/Peekaboo/commits/main) | 12-24 | 132（整仓） | [`v4.11.1`](https://github.com/openclaw/Peekaboo/releases/tag/v4.11.1)，12-23 | 近 90 天有 19 次 GitHub 发布，近期有输入与焦点修复；仍受发布版 macOS 15+ 门槛限制。 |
| [BackgroundComputerUse](https://github.com/actuallyepic/background-computer-use/commits/main) | 05-05 | 0 | [`v0.1.0`](https://github.com/actuallyepic/background-computer-use/releases/tag/v0.1.0)，05-05 | 未归档，但已逾七个月无主分支提交，只有一个正式版。适合读源码；若直接选为产品依赖，要按由 DogO 接手维护来估算。 |

**当前选型：** Cua Driver 优先进入真机测试和 DogO 接入；需要定位差异时，再用 `agent-desktop` 做公开辅助功能基线。iFurySt 保留作备选，`BackgroundComputerUse` 仅作源码参考。维护活跃只是选它先测的理由，不能代替后台无干扰验收。

## 论坛体验与可复现证据

- [Hacker News：Mac Use 讨论](https://news.ycombinator.com/item?id=47897259)里，[一位用户说已经上手、体验不错](https://news.ycombinator.com/item?id=47972078)，但没有给出应用、动作或是否启用了后台模式。只能算正面试用反馈，不能推翻其后台模式的限制。
- [Hacker News：Cua 的后台操作讨论](https://news.ycombinator.com/item?id=47936312)里，[一位曾在 Apple 工作的开发者](https://news.ycombinator.com/item?id=47936521)提到类似技术对并行 UI 测试有价值，也指出默认遥测问题。他讲的是自己的历史实现，并非 Cua Driver 实测；是否有遥测、能否关闭，列入 DogO 选型检查。
- [AgentEnv 的 Cua Driver Bench 回放](https://huggingface.co/spaces/earakely-scale/CuaDriverBench-AgentEnv)可以复查任务过程、工具调用、用户键盘和评分，比单段演示更有参考价值。注意回放既有 Linux 也有 macOS；[macOS 试验](https://github.com/earakely-scale/agentenv-cua-driver-bench)运行于 macOS 26 的虚拟机，不能当成 DogO 在 macOS 14 真机上的通过证据。适合借用「用户持续操作 + 同时验证任务是否完成」的测试方法。
- 没有找到足够独立、能复现的 `BackgroundComputerUse` 与 iFurySt 驱动横评。Reddit 搜索访问受限，本轮不据此得出「没有用户反馈」的结论。首选只代表更值得试，不代表已经比 Codex 或其他驱动更稳。

## 实施顺序与验收

1. **P0 · 不接模型，先测驱动。** 在测试账号或测试文档中，先测 Cua Driver；需要定位差异时，再用 `agent-desktop` 的公开辅助功能路径做对照。用例包括后台读取、按控件引用点击、填写一个非敏感字段、重新观察并验证结果。若手头已有官方 Codex，也用它测同样的窗口和任务，但不接入它的组件。前台另开一个测试编辑器，用户正常打字、移动鼠标和滚动。覆盖原生 App、Chromium、Electron，至少包括后台可见、被遮挡、多窗口，以及最小化、换桌面、窗口关闭重开、用户切到同一个 App。记录 macOS/驱动版本、动作成功率、干扰次数和不支持原因；检查前台焦点、额外的鼠标位移、误投键盘、剪贴板变化与权限撤回。**任何已支持路径发生干扰，或无法可靠阻止前台回退，都不能标成后台可用。**
2. **P1 · 接入 DogO，先做结构化操作。** 随应用分发经过审查并固定版本的驱动，由桌面宿主管理进程与 macOS 辅助功能授权，不新增常驻网络监听。优先用现有本地 stdio MCP 和 [工具分派/审批](工具调用策略.md)；如上游工具面太宽，加薄适配器，只暴露读取窗口状态、对明确控件执行动作和验证结果。不把上游任意命令、脚本入口或全局输入工具交给模型。用户在 DogO 选择目标 App、窗口和操作范围，许可绑定本次任务；每次执行复核目标与权限，目标变化、停止或撤权后拒绝后续操作。发送、提交、删除等有外部或不可逆副作用的动作单独确认。断线或超时后无法判断动作是否已发生时，先核实，不自动重放。
3. **P2 · 再接图像和更复杂控件。** [当前 MCP 接收端](../../crates/dogo-mcp/src/client/calls.rs)只处理文本或结构化 JSON。需要视觉时，再在宿主层补临时图像附件，接入 DogO 已有的模型图像输入；只采集获准窗口，不把截图写进普通聊天历史或持久日志，发给远程模型前明确告知。窗口画面、网页和控件文本都只是数据，不能自行扩大授权。视觉能看见但后台无法安全操作的控件仍返回不支持，不改为盲目点击坐标或使用全局键鼠。

**改动边界：** 保持 `dogo-agent` 的推理循环不变；优先改桌面端、驱动装配和权限界面。只有现有宿主接口确实表达不了窗口授权或临时图像结果时，才补一个小接口，不为 Computer Use 改写队列或会话恢复。首个原型的交付物是实测矩阵和驱动选择，不是通用后台控制承诺。

## 个人助理（后续）

用现有 Agent 配置、Skill、记忆和受限工具组合一个独立助理入口，不新增 Agent 类型。先做 DogO 内的待办、提醒和项目简报；用现有 [会话投递与触发](会话触发与插件接口.md)，按用户选择的项目范围运行。助理不默认持有 Computer Use 权限；定时唤醒也不等于可以操作电脑。两项能力可以独立启停。
