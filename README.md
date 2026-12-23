# DogOHarness

SwiftUI 客户端和 Web 前端共用 Rust 的模型适配、工具、任务调度与 SQLite 存储。桌面多个窗口通过私有管道连接同一后台进程。网页通过本机 HTTP 和 SSE 获取会话进度。开发者可先[独立运行一个助手](#独立运行一个助手)，再看[开发分层与扩展入口](docs/architecture.md)。六阶段验收记录见 [DELIVERY.md](docs/DELIVERY.md)。

**日常桌面构建默认带本机 OCR，Web 默认使用最小 Harness。** 保留单助手对话、项目与会话、模型配置、Skill、MCP、文件与 Shell 工具、审批、运行控制和历史恢复。十项可选功能暂停日常维护，源码和数据保留，详见[日常客户端范围与验收](docs/验收/Harness核心收敛与日常客户端.md)。

完整功能需先用 `DOGO_BUILD=full` 构建桌面或 Web，再为完整服务设置 `DOGO_FEATURES=full` 或单项开关并重启。下方各插件说明适用于包含对应功能的构建。最小服务若读到要求加载缺失插件的配置，会拒绝启动。切换前先检查数据目录的 `.env`。

## 桌面图片

在输入框粘贴截图、拖入文件或点「＋」混选图片和 UTF-8 文本文件。每条消息最多 4 张、共 8 MiB。PNG/JPEG 保留原图（可能含拍摄位置等元数据），其他可解码的静态图片转成 PNG。图片按会话保存在 SQLite 中，点击缩略图可查看，删除会话会清理对应图片。执行中可向支持图片的当前模型补图。若无法引导，发送按钮显示「排队」，按下一条消息所选模型判断图片能力。

- 支持视觉的模型直接接收原图，每次最多带入上下文中最近的 4 张、合计 8 MiB。切换模型、连接或工作目录后，在输入框「＋」菜单勾选「本轮共享其他模型或目录的历史图片」才会带入不同范围的历史图片。带图推理不自动换用备用模型。
- 支持工具的文本模型可按需调用本地 `ocr` 读取中英文。识别文字会交给当前模型，原图不外发给 OCR 服务。OCR 无法判断场景、颜色或布局。当前纯文本 CLI 不接收图片。
- ChatGPT 订阅优先读取模型声明的输入类型，旧列表按 GPT-4o、4.1、5、6 系列判断。网关、oMLX 和其他 HTTP 连接在数据目录的 `.env` 中按完整模型 ID 声明，如 `DOGO_VISION_MODELS=gateway/home/local-vl,omlx/my-vl`，重启后生效。
- 日常桌面构建默认启用 [Vision 插件](plugins/vision)。设置 `DOGO_FEATURE_VISION=0` 后重启可关闭，原生传图和历史预览仍可用。显式使用 `DOGO_FEATURES=minimal` 时需要单独设置 `DOGO_FEATURE_VISION=1` 才能启用已编译的插件。

## 选择构建

在 macOS 上从仓库根目录运行。输出目录须不存在。每次只复制构建源码，使用独立的空构建目录。Minimal 构建完全排除 `plugins/`，Full 构建在缺少必要文件时停止。两者都保留普通 Skill、MCP、Shell、审批、项目隔离及历史恢复。

```sh
DOGO_RELEASE=1 zsh scripts/build-profile.zsh minimal target/dist/minimal
DOGO_RELEASE=1 zsh scripts/build-profile.zsh full target/dist/full
zsh scripts/verify-profiles.zsh target/dist/minimal target/dist/full
```

每个目录包含已签名的 `DogO.app`、静态站点 `web/`、构建指纹和编译清单。以下命令依次示范两种独立启动方式，退出前一个应用再启动另一个。测试使用不同的数据目录，模型在各自的设置中配置。个人数据目录里的 `.env` 优先于进程环境变量。

```sh
DOGO_DATA_DIR="$PWD/target/demo-minimal" DOGO_FEATURES=minimal target/dist/minimal/DogO.app/Contents/MacOS/DogO
DOGO_DATA_DIR="$PWD/target/demo-full" DOGO_FEATURES=full target/dist/full/DogO.app/Contents/MacOS/DogO
```

Web 后端在导入模型配置后运行对应包内的 `DogO.app/Contents/MacOS/dogoharness`，静态站点用 `python3 -m http.server 5173 --bind 127.0.0.1 --directory target/dist/minimal/web`。完整站点换为 `full/web`，管理权限按下方 Web 说明设置。详见[七阶段方案](docs/规划/最小Harness与插件化七阶段实施方案.md)、[插件开发指南](plugins/README.md)及[构建验收](docs/验收/第五至七阶段-最小与完整构建.md)。

## 源码目录

[工作区](Cargo.toml)包含七个 Rust 库和一个服务端程序。开发时从本仓库根目录运行命令。

| 目录 | 用途 |
| --- | --- |
| [crates](crates) | [模型协议](crates/dogo-ai)、[单助手循环](crates/dogo-agent)、[运行与授权](crates/dogo-harness)、[技能](crates/dogo-skills)、[记忆](crates/dogo-memory)、[MCP](crates/dogo-mcp)、[存储](crates/dogo-storage) |
| [apps](apps) | [服务端](apps/server)、[macOS](apps/desktop)、[Web](apps/web) 和各自的测试 |
| [plugins](plugins) | [本地 OCR](plugins/vision)、HTML 预览、用量统计、计划任务、[全局运行监视](docs/验收/第五阶段-全局运行监视.md)、[交互式终端](docs/验收/第五阶段-交互式终端.md)、[记忆与笔记](docs/验收/第五阶段-记忆与笔记.md)、[变更审阅](docs/验收/第五阶段-变更审阅.md)、[经验复用](plugins/experience)、[协作](plugins/collaboration)和[交付检查](plugins/delivery)。参见[样板插件验证](docs/验收/第三四阶段-插件机制复验.md) |
| [extensions](extensions) | 可选的[个人知识库](extensions/knowledge/SKILL.md)、[待办](extensions/todo/SKILL.md)和[写作](extensions/writing)模板 |
| [resources](resources) | 通用模板、Markdown 渲染依赖和[资源组装脚本](resources/build_assets.py) |
| [docs](docs) | [依赖与源码路径](docs/architecture.md)、[设计记录](docs/ARCHITECTURE_PLAN.md)、[交付验证](docs/DELIVERY.md) |

## macOS 原生客户端

在「设置 → 助手与技能 → …」管理默认助手、复制和删除。右键侧栏项目修改名称或默认目录，使用会话菜单移动、置顶、归档和导出。悬停在提问上可以从该处分支重答。备份与恢复见「设置 → 本地数据」。详见[管理入口、备份范围和后续待办](docs/规划/最小Harness基础管理与对话待办.md)。

[桌面源码](apps/desktop/Sources)按窗口、基础服务、对话、检查器、设置、Markdown 和插件接入分组。见[桌面文件导航](docs/DESKTOP_UI_REDESIGN.md#五按修改范围定位代码)与 [Web 目录整理待办](docs/规划/Web客户端目录整理.md)。

macOS 14 及以上。源码开发需要 Command Line Tools、Rust、Cargo 和 Python 3。构建优先使用项目内的 `target/toolchain/rust/bin`。`./DogO.command` 构建、安装并打开 `/Applications/DogO.app`，更新前先退出旧实例。普通构建只在 `target/desktop-build/` 缓存签名内容，显式运行独立发布脚本仍会在指定目录生成应用包。首次安装可直接运行以下命令。

```sh
./apps/desktop/build.sh
./apps/desktop/install.sh
open /Applications/DogO.app
```

开发版使用新建的数据目录，当前数据结构不迁移旧数据库和旧供应商配置。默认目录为 `~/Library/Application Support/DogO-Harness`，包含 `.env`、SQLite、模型连接和窗口草稿。可用 `DOGO_DATA_DIR` 指定其他绝对路径。重新安装不会清空已有目录。无模型时可先进入全局模型面板添加连接。

`LLM_API_URL` 的路径以 `/chat/completions` 结尾时使用 Chat Completions，其余路径使用 Responses。两种网关均可搭配本机 oMLX。先启动 oMLX，将 `http://127.0.0.1:8000/v1/models` 返回的模型 ID 写入 `DOGO_OMLX_MODEL`，端口由 `DOGO_OMLX_PORT` 指定，默认 8000。配置后本地助手成为启动默认助手。模型名以 `omlx/` 开头时，Rust 去掉前缀，只访问本机回环地址，不携带远程密钥。客户端显示本地流式回复，支持停止生成。

oMLX 请求连接上限为 10 秒，等待首个正文、推理或工具增量最多 30 分钟。开始输出后，每次有效增量重置 180 秒空闲计时。缓存未命中时，oMLX 可能需要重新计算历史前缀。DogO 无法直接判断 GDN 检查点是否存在。

本地 oMLX 普通对话、追问、恢复和重规划共用上下文预算。`DOGO_OMLX_CONTEXT_TOKENS` 默认 256000，按实际模型窗口配置。文本按约 3 字节/token 估算，另外预留输出和图片空间。默认在约 128K、180K、220K 分级整理旧读取、搜索和命令输出。显式 KiB 和轮数限制仍优先执行。内存保护中止预处理时，仅在无可见输出且能缩小输入时重试一次。完整审查不自动缩减，原始历史和断点保留。

只使用本地模型时，`.env` 只需设置 `DOGO_OMLX_MODEL`。使用非默认端口时再设置 `DOGO_OMLX_PORT`。删除或注释示例中的三个 `LLM_` 配置项即可，无需提供网关密钥。如果旧助手选用的模型已移除，发送消息时会提示到助手设置中重新选择。

桌面侧栏按项目列出会话，支持同时展开多个项目。点击箭头只展开或收起列表，点击项目名称回到最近打开的会话。普通会话独立列在项目下方，汇集所有助手未关联项目的会话。左上方的归档按钮可以切换到归档列表。协作进度折叠在对应的提问下。需要完整记录时，打开「更多 → 会话执行记录」。

长任务执行中，聊天区会展示主助手随工具调用给出的最近一条进展说明。模型自行决定何时说明，系统不会为此单独请求模型。点击「执行追踪」可在独立面板查看当前回合。所有步骤从同一个时间起点绘制，横条重叠代表并行，橙色部分表示审批等待。展开一行可核对调用编号、耗时、用量及已有结果。只有打开追踪或执行详情时才刷新单个任务的明细。

桌面端普通会话的暂停操作位于输入框「＋」菜单中。暂停请求在后续执行点生效，当前步骤可能完成。任务如果已完成，就直接展示结果。暂停后可在会话里恢复，暂停不会把原消息回填进输入框。

桌面端按 ⌘N 在当前范围新建会话，⌘F 跨项目和普通会话搜索标题与正文。搜索会自动展开命中的项目，清空搜索后恢复之前的展开状态。工作目录优先使用会话选择、项目默认值，然后选用唯一目录或上次选择。目录失效时需要重新选择。

- 回车发送，Shift + 回车换行。任务接受引导时回车补充要求，⌘ + 回车排队。引导沿用运行中的配置。若提交期间任务已结束，保留草稿供确认。
- 输入 `$` 或 `/` 查看技能，按 Tab 接受第一项。附件可逐个移除。文本文件单个最多 40 KiB，发送时拼接成带文件名的 Markdown 代码块。
- 聊天时间线折叠连续读取和搜索，单独显示编辑、命令与委派。每轮展示最近 100 个工具步骤，完整记录见执行追踪。
- 用铅笔编辑历史提问，或在「…」里重新生成。默认保留原对话并在标题下切换分支，也可另存为独立会话。分支只复制原问题之前的可见对话与图片，工具可能重新执行。
- 权限按钮可直达「权限与安全」。会话选择退出应用后保留；完全放行只在当前窗口存活期内有效。运行时聊天栏显示当前任务实际模式。切换模式或选择「跟随助手」后，服务确认才更新当前任务后续步骤和会话选择。已排队任务、待确认操作及恢复时的原始模式保持不变。后台服务、删除文件、可写 MCP 与委派等仍按规则逐次确认。

切换接收助手时，默认只交接可见问答。要保持会话仅在本机推理，请全程使用本地助手，并注意委派目标和外部工具的配置。

⌘⇧N 打开独立窗口。消息支持 Markdown 标题、列表、引用、表格、代码块、链接和原文切换。历史按 30 轮向前加载。可分别开启早期记录摘录与按编号重读、项目笔记共享。笔记只注入当前项目中拥有实际读取权限的助手。

### 聊天与设置

点左下角「设置」或按 ⌘, 打开设置中心。技能安装、长期绑定、助手权限和协作流程在「助手与技能」中管理。聊天栏可切换会话模型和模式、引用已绑定技能及启用已有流程。切换设置页选择的助手不会交接已有会话。

点 HTML 代码块旁的「预览 HTML」，或点聊天窗口右上角的指南针图标选择本机 UTF-8 HTML 文件（最多 4 MiB）。预览支持源码切换、复制和内嵌样式。默认禁止脚本，可信页面可单独开启内联脚本。仅支持内嵌资源，无法加载网络或相邻目录文件。打开本机预览不会把内容加入消息。

### 桌面记忆文档

设置 `DOGO_FEATURE_MEMORY=1` 并重启后，打开「设置 → 记忆文档」切换范围、创建补充文档或用外部编辑器打开。数据目录下的 `memory/` 按助手和项目 ID 分隔，重命名不改变绑定。推荐用短入口概括规则、列出详细文档及使用时机。

| 入口 | 加载范围 |
| --- | --- |
| `agents/<助手 ID>/INSTRUCTIONS.md` | 助手指令，最多 64 KiB |
| `agents/<助手 ID>/MEMORY.md` | 助手私有记忆，跨会话使用，最多 4000 字符 |
| `personal/MEMORY.md` | 仅在「助手与技能 → 模型与上下文」勾选读取个人共享记忆的助手使用，最多 16 KiB |
| `projects/<项目 ID>/NOTES.md` | 当前项目且有工作目录、开启项目笔记并有实际读取权限时使用，最多 16 KiB |

补充资料用同一目录下的普通 UTF-8 `.md` 文件，每份不超过 64 KiB，避开上述入口名。工具索引每个范围最多扫描 512 个目录项、列出 64 个文档名。支持工具调用的助手可按需用 `read_memory` 读取。授权「更新私有记忆和补充文档」后，可用 `memory_update` 更新自己的记忆入口，或用 `write_memory` 新建、按读取版本修改自己的补充文档。此授权不包含修改助手指令、共享或项目文档。

助手指令 `INSTRUCTIONS.md` 始终同步。首次启用记忆时从 SQLite 生成已有助手及项目的记忆入口文档。之后读取时同步手动修改，旧版表单或工具写回冲突会失败。清空入口请保留空文件，删除助手和项目入口文件会从缓存重建。数据库仍保存会话、权限、修订号及最近同步的入口内容。关闭记忆后，模型请求会跳过历史中的记忆工具调用及结果。普通对话正文和已保存的数据仍会保留。

### 全局模型配置

在「设置 → 全局模型」查看已配置的模型。创建或编辑助手时，只在「模型」下拉框选择。远程 API 地址、密钥和订阅授权均由本机 DogO 统一管理。桌面和 Web 通过 `GET /api/models` 读取各自可用的列表，命令行助手仅限桌面，接口返回模型引用、显示名和可用思考档位。

- **DeepSeek 与其他 API 网关**沿用 `.env` 的 `LLM_API_URL`、`LLM_API_KEY`、`LLM_MODEL`。同一网关的其他模型填入 `LLM_MODELS`，用逗号分隔。添加其他供应商用 `LLM_PROVIDERS` 和对应的 `LLM_<名称>_API_URL`、`_API_KEY`、`_MODELS`。同名上游模型会按连接分别显示。完整示例见 [.env.example](.env.example)。
- **本机 oMLX** 使用 `DOGO_OMLX_MODEL`，同一服务的其他模型可列入 `DOGO_OMLX_MODELS`。
- **ChatGPT 订阅**在「全局模型」中点击「使用 ChatGPT 登录」，在系统浏览器授予 DogO 订阅推理权限。授权成功后打开助手设置即可选择账号返回的模型。浏览器未回调时，可在面板点击「取消等待」，也可直接关闭面板。取消不会主动撤销已有订阅。也可在本机执行 `/Applications/DogO.app/Contents/MacOS/dogoharness --login-chatgpt`；Web 用户在运行后端的机器执行同一命令。DogO 通过官方 Responses 接口发送上下文，自行执行已授权的 Skill、MCP 和命令审批。[官方接入文档](https://developers.openai.com/siwc/token-sharing-open-source)
- **断开订阅**可在「全局模型」中操作，或运行 `dogoharness --logout-chatgpt`。DogO 将订阅凭据保存在 `~/.config/dogoharness/chatgpt/` 的仅用户可读写文件，自动续期。桌面与 Web 以同一系统用户运行时共享此授权。
- **Grok** 支持 API Key。设备授权入口需要 xAI 为 DogO 注册的客户端 ID。使用 [xAI 公开授权端点](https://auth.x.ai/.well-known/openid-configuration) 完成设备登录、模型发现和刷新。请核对 [API 计费](https://docs.grok.com/console/billing) 与 [订阅模型权益](https://docs.grok.com/build/agents-window/models-and-pricing)。登录成功本身不能证明推理费由订阅承担。
- **自定义连接** 在全局模型面板配置地址、密钥、模型列表、限流后的备用模型、每百万 Token 的输入输出价。凭据使用数据库旁的 `.connections` 私有目录存储，文件权限 0600。运行中禁止替换连接。模型请求遇到限流或可重试网关错误会先重试，再按设置切换同供应商的模型。上游没有返回用量时会标明估算。用量页按 UTC 自然月统计请求次数、Token 总量和估算费用。统计结果不干预执行。

### 配置日常编码助手

在「设置 → 助手与技能」新建或编辑助手。身份、模型、技能、权限、协作一次保存，任一设置发生版本冲突时保留整个编辑草稿。MCP 连接仍在独立面板管理。角色模板只为新建助手填入职责和建议权限，保存前可调整。

| 入口 | 用法 |
| --- | --- |
| 模型 | 选择全局模型及其支持的思考档位。DeepSeek 的 Chat Completions 会按所选档位传递思考参数，并在同环境的工具循环续传推理字段。[DeepSeek 思考模式](https://api-docs.deepseek.com/guides/thinking_mode/) |
| 输入框的模式菜单 | 切换当前会话的模型、快速模式或思考档位。发送后沿用，可选「使用助手默认设置」还原。固定助手保留各自模型，临时助手默认跟随本轮模型。 |
| 上下文 | 默认仅在执行助手、模型引用、服务地址和工作目录关联相同的情况下续传工具历史。可改为仅对话正文或仅本轮。正文仍可能包含助手主动引用的代码。历史轮数指本轮之前的用户回合数。输入大小按规范化后的指令、消息和工具定义的字节数估算，不等于供应商 Token 数。 |
| 上下文裁剪 | 优先移除最早的完整历史回合，必要时省略长工具结果中段。用户输入超限时明确报错。只影响模型请求，本地记录保留。 |
| 技能 | 可自动发现、只列所选、固定载入或关闭。项目技能按当前工作目录解析。桌面全局技能按助手显式绑定，普通会话也能使用。输入框菜单列出本轮可用的技能，点击插入 `$名称`。关闭技能发现后，普通读文件权限依然独立生效。 |
| 会话 | 当前回合显示协作进度、提问和待审批操作。展开可查看负责助手、模型、交接、依赖、历史尝试和文件改动。普通问答只显示对话。 |

通过 oMLX 调用本地模型时，同一用户轮次内重复执行相同参数的 `read_file`，若内容完全相同且不少于 1 KiB，模型请求中只保留最新一份正文。更早的重复项保留调用记录和省略提示。持久化历史、不同版本的内容和完整审查请求不受此优化影响。

### 全局运行监视

设置 `DOGO_FEATURE_MONITOR=1` 并重启后，在 macOS 侧栏选择「运行监视」（⌘J），或在已授权的网页管理端打开「会话与项目 → 运行监视」。这里汇总所有项目和普通会话的运行槽位、队列、待审批、待回复、暂停、失败与中断、后台计划，以及按 UTC 自然月统计的模型调用次数和 tokens。含估算的用量标注「约」，单次记录显示该次运行的累计用量。后台计划包含等待触发的单次计划、周期计划、文件事件、正在执行和调度异常的计划。

打开面板时每 5 秒刷新，关闭后停止。列表按状态筛选后每页取 40 项。选择「进入会话」切回原项目和会话，审批、回答、暂停、返工和计划修改都在那里完成。普通网页服务和关闭监视的管理端都不挂载 `GET /api/monitor`。关闭监视后，会话进度、审批和侧栏活动仍会更新。

### 核心助手与协作

普通对话默认由一个助手完成，无需额外的规划请求。启用按需协作后，主助手可以在用户要求分工、独立复核或确有并行工作的情况下自行选择成员。开启「协作流程」或明确调用流程技能时按指定路径执行。派发前会检查分工、依赖、工具权限和交付条件。

1. 在「设置 → 助手与技能」选中主助手，进入「工具权限」打开「委派子任务」。最小版即可委派固定助手进行只读咨询。关闭委派仍可独立使用普通技能。
2. 启用协作插件，在「协作流程」打开「允许按需创建临时助手」后，日常问题可以直接回答，复杂请求可用 `plan_tasks` 一次安排固定和临时助手。固定成员默认包括其他非命令行助手。打开「手动指定固定助手」可缩小范围，留空即可只用临时角色。
3. 需要指定流程时，选择「主助手自动拆分」或「手动编排」，发送时打开「协作流程」。例如让两位开发分别改不同模块，给第二项勾选并行，第三项只读审查。手动流程可保存为模板。可选共享最近 3 轮可见问答，合计最多 8 KiB。跨模型协作会将目标、共享正文和上游结果传给相应模型。
4. 在会话里展开协作进度，可以反馈、追加、编辑待执行步骤、停止、暂停或重试。失败后选择需要返工的步骤并写明意见，后台重做该步和依赖它的步骤，其他分支按快照复用。已完成的临时角色可「保存为固定助手」，只带入职责、模型和所用技能，工具权限另行设置。

模型根据消息和可用助手名册决定是否分工。普通对话提到助手名不会改变工具列表。需要固定参与者时，在流程技能里用 `member` 或 `agent_id` 显式绑定。执行前仍会检查计划结构、依赖、成员身份和权限。

临时助手仅存在于本次协作记录，不继承核心助手的私有记忆，不能再次委派。可选模型须由核心助手预先授权，不能选命令行助手。技能和工具受核心助手及临时角色权限约束。命令、MCP 和向用户提问默认关闭。子任务使用命令或 MCP 还需开启助手的相应协作授权，命令继续遵循隔离和审批规则。

需要落盘、执行命令或调用 MCP 的操作应列入分工。协作完成后，有文件改动时核心助手在候选副本内复核并裁决。没有文件改动时核心助手只用已有结果汇总，工具调用会整批拦截，避免重复执行。普通会话独立使用工具的权限保持不变。

在只读步骤勾选「仅使用会话和交接材料」，固定助手就能在没有工具、没有项目副本的情况下处理文本。手写流程时，固定成员在步骤上设 `context_only: true`，临时成员在 `temporary` 里设同名字段。这项限制不适用于外部 CLI，选择这种模式时需使用 API 或本地模型。

成功后展开会话内的协作卡片，点「保存为流程技能」可预览可编辑的 `SKILL.md`。草稿保留分工、依赖、角色技能和验收条件，固定成员按唯一名称引用。它不复制模型回复、私有记忆、命令正文或授权。任务说明本身可能包含项目细节，安装前请核对并去除敏感信息。下次调用会重新检查所有授权。跨目录工作流请继续使用手动流程模板。

#### 用技能编排

- 能力技能提供方法，角色技能可在文件头写 `kind: role`。临时角色用 `skills` 选择已授权的技能和依赖。全局技能使用 `global/名称`，需先绑定到核心助手。
- 流程技能在自己的 `SKILL.md` 里写一个独立的 `dogo-workflow` 代码块。把 `$技能名` 放在消息开头即可启动，优先于手动或自动编排。每轮只选一个流程。自动拆分时也可使用固定载入的流程。引用文档中的示例代码块不会触发编排。
- 每步指定 `agent_id`、唯一的已授权固定助手名 `member` 或 `temporary` 三者之一。角色可选 `model`、`skills`、`commands`、`mcp` 和 `ask_user`。只读的 `context_only` 角色仅接收指令和交接内容，无需复制工作目录。流程技能和自动拆分限定在当前目录。
- 只读临时角色选择「独立审查文件」或填写 `independent_review: true`，须依赖同一目录内带 `check` 的交付步骤。审查人看得到原始要求、本轮指定共享的对话和候选文件，不附上其他助手的交接结论。自动返工后可对照本人上轮的意见。该模式与 `context_only` 互斥。文件可见范围受父子助手的共同读取权限和工作副本限制。
- 审查人用 `read_file` 完整读取当前版本，再单独调用 `review_changes`。结论为通过（`approve`）、要求修改（`request_changes`）或拒绝（`reject`），`summary` 说明判断依据。审查标准由任务和 Skill 提供。若上下文放不下完整文件、缺少有效裁决或检查失败，停止写回。

```dogo-workflow
{
  "tasks": [
    {"temporary":{"role":"需求核对","context_only":true},"task":"根据用户提供的材料列出未满足的要求","read_only":true},
    {"member":"风险复核","task":"核对关键假设和边界情况","context_only":true,"read_only":true,"parallel":true}
  ]
}
```

#### 由 Skill 声明验收规则

在可写步骤的 `check` 中指定项目内的 UTF-8 文本文件。下面这份流程可直接放进项目技能的 `SKILL.md`，用于生成一份短发布说明。

```dogo-workflow
{
  "tasks": [
    {
      "temporary": {"role": "记录员"},
      "task": "将本次变更写入 release.md。首行写一级标题，正文包含更新内容。",
      "read_only": false,
      "check": {
        "path": "release.md",
        "validators": [
          {"kind": "markdown_heading"},
          {"kind": "text_length", "unit": "lines", "min": 2, "max": 12},
          {"kind": "pattern", "pattern": "更新内容"}
        ],
        "max_revisions": 1
      }
    },
    {
      "temporary": {"role": "核对员", "independent_review": true},
      "task": "核对发布说明是否准确覆盖本次变更，说明结论和依据。",
      "read_only": true,
      "depends_on": [1]
    }
  ]
}
```

每份文件支持 1–8 条规则，全部通过才满足要求。只填路径时默认检查非空，单文件读取上限为 64 KiB。

| 规则 | 使用方法 |
| --- | --- |
| `file_exists`、`non_empty` | 确认文件可读，前者允许空文件，后者要求至少一个非空白字符。 |
| `file_changed` | 本步须新建文件或修改内容。合并结果仍须与项目初始版本不同。适用于明确要求修改已有内容的任务。 |
| `text_length` | `unit` 为 `characters`（Unicode 标量）、`words`（按空白分词）、`lines` 或 `bytes`。可设 `min`、`max`、`skip_first_line`。上限为 0 表示不限。按字符计数时可用 `filter` 正则筛选单个字符。 |
| `markdown_heading` | 首行是非空的 Markdown 一级标题，后续有正文。 |
| `json_object` | 整个文件须是 JSON 对象，`keys` 可列出必须存在的顶层字段。 |
| `pattern` | 通过 `pattern` 字段声明自定义正则表达式，在整份文本中匹配。 |
| `command` | 使用主助手预先设置的验证命令。用于运行自定义检查程序，按退出码判定。Skill 不能携带命令正文，模型生成的临时计划也不能新增该要求。 |

单步的 `max_revisions` 可设为 0–2，默认为 0。交付检查失败会消耗返工次数。本地模型返回空结果或生成被截断时，如果本次没有发出工具调用，也可按同一规则修复。重试会计入实际用量。网络中断或外部工具结果未知时不走这条重试路径。

验证命令遵循助手权限、隔离和审批规则。每个工作目录的合并候选副本只验证一次。声明了 `command` 的目录即使没有新改动也须验证。验证过程产生的文件不会进入审查副本或写回项目。缺少验证命令、缺少权限、审批被拒或退出码非零时停止交付。

#### 独立审查与返工

临时助手的单文件交付步骤可设置 `check.review_revisions`，默认 0。下游须全部为只读临时审查人。至少一人要求修改且其余人均通过或要求修改时，系统将当前文件和本轮意见交回原步骤。执行者只能修改指定文件。系统重新运行检查，再让所有相关审查人独立复审。明确拒绝、工具失败或返工次数用尽时停止，不写回项目。

参与自动返工的步骤均不得申请命令、MCP 或提问。模型临时生成的计划不能自行开启此选项。完整示例见[写作扩展](extensions/writing/README.md)，其中的篇幅、结构和审查要求都由技能声明。

#### 并行与合并规则

- 每轮最多 8 项。`depends_on` 使用从 1 开始的前序编号，空数组表示独立。省略时按顺序或 `parallel` 并行组运行。无关步骤不等待整个组。可按步骤选择同一项目关联的不同仓库。
- 工作副本包含本地未提交文本。可选在临时仓库内为各项创建独立 Git worktree、分支和提交，不改变原仓库的索引和分支。过滤链接、二进制、超过 2 MiB 的文件及常见凭据和构建目录，最多 20,000 项、64 MiB。可创建目录、删除、移动、重命名及修改文本。
- 互不重叠的改动自动合并。冲突可交给指定助手，只接受冲突文件的修复并要求再验证。需要审查变更的只读步骤和最终主助手须独立调用 `review_changes`。拒绝、要求修改、普通文本或验证失败都会阻止写回。可用 `block_merge` 报告阻塞。
- 选择「仅预览」后，验证和审查通过的候选文件会保留，等待人工确认。设置 `DOGO_FEATURE_CHANGE_REVIEW=1` 并重启，可在执行记录或协作详情中逐文件、逐段应用和撤销。关闭插件不会自动发布待确认的变更。外部改动会阻止覆盖。多仓库发布逐项复核权限和基线，中途失败尝试撤回本批修改，保留外部冲突现场。多文件替换不具备断电原子性。
- 版本记录覆盖内置文本工具和协作发布。终端、Shell 或外部 MCP 的副作用需独立核对。预览与撤销不会还原外部工具副作用、文件属性和所有父目录。

接口沿用 `POST /api/conversations/{id}/turns` 的 `workflow: true`。助手设置中 `preferences.auto_split: true` 启用自动规划，关闭时使用 `preferences.workflow`。手动配置示例中第二项与第一项同组，第三项等待合并。请替换为已授权的助手 ID。

```json
{
  "auto_split": false,
  "teammates": [2, 3, 4],
  "workflow": [
    {"agent_id": 2, "task": "修改解析函数", "read_only": false},
    {"agent_id": 3, "task": "补充边界测试", "read_only": false, "parallel": true},
    {"agent_id": 4, "task": "检查实现和测试，有阻塞问题时调用 block_merge", "read_only": true}
  ]
}
```

### 内置工具与 MCP 调用策略

可用 `DOGO_TOOL_POLICY_PATH` 指向一份 JSON 文件，按工具、助手、工作目录 ID 及调用参数依次匹配 `allow`、`deny`、`ask`。默认沿用已有权限。策略要求确认时只允许单次批准，缺少审批通道时阻止执行。详见[配置与验证](docs/规划/工具调用策略.md)、[示例文件](docs/规划/tool-policy.example.json)和[工具体系与插件规划](docs/规划/工具体系与插件演进.md)。

### 桌面命令审批

在「设置 → 助手与技能 → 权限」中开启「申请执行本地命令」。普通会话使用默认工作目录，项目会话使用已选目录。默认逐条询问。勾选「自动放行当前目录查询」后，完整匹配的 `pwd`、`ls`、`ls -a`、`ls -l`、`ls -la`、`ls -al` 会直接执行系统自带程序。在「助手执行设置与临时授权」中可以配置完整命令白名单。白名单适用于该助手的所有工作目录，命令仅在隔离环境中自动运行。执行记录中的 `approval` 显示 `automatic` 或 `manual`。助手发起需要审批的 `run_command` 后，对话中会列出完整命令、工作目录和接收结果的助手。点击「允许这一次」仅批准当前请求。点击「拒绝」或等待五分钟，命令不会执行。切换到别的会话后，可以在原会话继续审批。临时授权可选当前任务、会话或工作目录，始终限定同一个助手、目录、命令与隔离方式。可在助手执行设置里撤销。修改该助手的工具权限或执行设置会清除其临时授权。

普通手动审批的宿主命令可访问当前用户权限内的其他文件。可为助手强制启用隔离执行。macOS 使用 sandbox-exec，Linux 使用 bwrap，缺少隔离能力时拒绝执行。隔离命令禁用网络并限制文件访问。白名单和流程子任务只用隔离执行。子任务需要父子双方同意命令或 MCP，MCP 仍在独立进程中运行。前台 Shell 和后台进程管理始终保留。

设置 `DOGO_FEATURE_TERMINAL=1` 并重启后，可在桌面检查器或 Web 管理端打开终端，手动启动命令、查看输出、发送输入和停止进程。主助手可单独申请后台服务，仍需审批。关闭面板后进程继续运行，撤销命令权限或退出服务时回收。插件关闭或缺少本地组件时，使用「后台进程」查看、停止和清除记录。

「助手执行设置与临时授权 → 前台命令执行环境」可选 `docker:python:3.13-alpine`、`vm:实例名`（Multipass）或 `ssh:主机别名`。目标需提供 Linux sh、base64、timeout。Docker 仅使用现有镜像并关闭容器网络。SSH 需要预先配置非交互登录和可信主机密钥。验证主机与实例属于可信测试环境后再批准，远端可访问自身资源和网络。每次执行均需确认，只发送清单中指定的普通文本。返回输出，不同步远端写入。传输中断后需人工核对远端结果。

### 长任务与恢复

当前回合支持停止、暂停和恢复。模型可持续调用工具，直到完成任务、遇到错误或收到停止请求。服务重启后不会重放已发出但结果未知的操作。可复用基线和设置一致的已完成步骤。重复失败会要求模型调整计划，无进展时停止。连续相同工具失败三次会中止。

在「更多 → 会话计划」中为当前会话指定助手、目录与可选协作流程。可选一次、周期（最短一分钟）或现有文本文件内容变化。仅服务在线时调度，重启合并补跑一次，未完成的同一会话不会堆积新计划。计划入队、模型请求、命令和审批沿用普通任务规则。移除计划不会自动停止已入队任务。

`DOGO_RUN_SLOTS` 默认为 4，所有项目和普通会话共享执行槽位。单个会话内按提交顺序执行。「项目排队优先级」可设为 0–5，默认为 2，数值越大越优先。每等待 30 秒提高一级。

### 构建与发布

`./apps/desktop/package.sh` 将已构建应用打包，输出到 `target/packages`。本地包有 `-local` 后缀。应用菜单可检查更新，可选每日首次启动时自动检查。仅正式安装至 Applications 的 Developer ID 版本可自动安装匹配架构、团队签名、应用标识、系统评估和版本号的发行包，下次启动生效。

推送分支和提交 PR 不会自动运行 CI。需要验证或下载开发包时，在 [DogO 工作流](https://github.com/Hcshenziyang/DogO-Harness/actions/workflows/ci.yml) 页面选择 Run workflow。手动运行只验证和打包。

推送 `v*` 标签会触发验证。验证通过且标签与应用版本 `vX.Y.Z` 一致时，才会签名并发布。`release` 环境需要 `DOGO_CERTIFICATE_BASE64`、`DOGO_CERTIFICATE_PASSWORD`、`DOGO_SIGN_IDENTITY`、`DOGO_APPLE_ID`、`DOGO_TEAM_ID` 和 `DOGO_APP_PASSWORD`。本机可用 `DOGO_RELEASE=1`、`DOGO_SIGN_IDENTITY` 和已有的 `DOGO_NOTARY_PROFILE` 构建签名包。没有证书时不会发布本地包。

### 桌面测试

在 macOS 项目根目录运行 `zsh apps/desktop/tests/check-desktop.zsh`，会依次执行 Rust 和集成测试、重建应用、校验签名并运行 Swift 测试。需要已安装的 Rust、Swift 和 Python 3。设置 `DOGO_BROWSER_TESTS=1` 可加入浏览器验证。真实本机模型和钥匙串验证默认关闭。具体结果与剩余工作见[桌面与协作改进记录](docs/DESKTOP_PROGRESS.md)。

构建应用后，可用以下命令测试桌面管道、模型路由、工具回传、草稿恢复和会话持久化。协作草稿回归使用完整测试服务和临时数据库。

```sh
cargo test --locked --test web_flow desktop_model_routing
cargo build --locked -p dogoharness --target-dir target
swiftc -module-cache-path target/desktop-swift-cache \
    apps/desktop/Sources/Plugins/{ClientFeatures,PluginRegistry}.swift \
    apps/desktop/Sources/Core/{Models,Service,Workspace}.swift \
    apps/desktop/Sources/Settings/{SkillTemplates,MCPProfile}.swift \
    apps/desktop/tests/Desktop.swift -o target/desktop-tests
DOGO_TEST_SERVICE="$PWD/target/debug/dogoharness" target/desktop-tests
```

需要验证真实本地流式推理时，在 oMLX 启动后运行 `DOGO_TEST_SERVICE="$PWD/target/debug/dogoharness" TEST_OMLX_MODEL=Qwen4-35B-A3B-oQ4e-mtp target/desktop-tests`。请按本机模型 ID 替换变量值，非默认端口可同时设置 `TEST_OMLX_PORT`。该用例使用独立临时目录，关闭远程网关，验证多次增量更新、停止回复、重新发送和工具回传。测试会在临时工作目录批准一次完整匹配的 `pwd`，再验证按描述及按名称加载工作区 Skill。设置 `TEST_MCP_KEYCHAIN=1` 可同时测试钥匙串保存、重连及清除测试条目。

构建后可额外运行下面两组回归。恢复测试使用同一份后端程序和临时数据库，只中断测试自己启动的进程。真实推理测试只请求指定的本地模型，使用临时数据库和工作目录。

```sh
python3 apps/server/tests/restart_flow.py target/debug/dogoharness
# 同时验证带交付检查的流程
python3 apps/server/tests/restart_flow.py target/debug/dogoharness --checked
TEST_OMLX_MODEL=模型ID TEST_OMLX_PORT=8000 python3 apps/server/tests/live_hybrid.py target/debug/dogoharness direct adhoc plan review write delivery code mcp
```

## 运行 Rust 服务与 Web 端

准备支持 Rust 2024 edition 的 Rust 和 Cargo。首次配置时，在项目根目录运行 `cp .env.example .env`，已有 `.env` 时直接编辑。下面用 DeepSeek 举例。

```dotenv
LLM_API_URL=https://api.deepseek.com/responses
LLM_API_KEY=your_api_key
LLM_MODEL=deepseek-flash
```

`LLM_API_URL` 填完整的 Responses 或 Chat Completions 接口地址，例如自建网关的 `https://gateway.example/v1/responses`。`LLM_MODEL` 和 `LLM_API_KEY` 分别填这个网关的模型名和密钥。在第一个终端加载配置并启动后端。

```sh
set -a
source .env
set +a
cargo run --locked -p dogoharness --no-default-features
```

在第二个终端，从项目根目录启动静态前端。它只依赖 Python 3 标准库。

```sh
python3 apps/web/serve.py
```

浏览器打开 <http://127.0.0.1:5173> 即可对话。两个服务都监听本机。本机服务会组装 [Web 源文件](apps/web/public/)、公共资源和扩展。扩展目录变更后重新启动服务。交给其他静态服务器托管时，先运行 `python3 resources/build_assets.py web target/web`，再发布生成的 `target/web/`。输出路径须为新目录或空目录。

后端默认地址是 `http://127.0.0.1:8787/api`。修改 API 端口时，在后端设置 `DOGO_API_PORT`，并把前端的 `apiBaseUrl` 改为新的 API 基址，再重启两个服务。模型密钥只在后端配置。[前端配置文件](apps/web/public/config.json)

修改网页端口时，例如用 `python3 apps/web/serve.py --port 8080`，在后端将 `DOGO_WEB_ORIGINS` 设为 `http://127.0.0.1:8080`。多个允许来源以逗号分隔。使用同源反向代理时，`apiBaseUrl` 可以填 `/api`。代理转发请求时使用后端的本机 Host，后端的允许来源填浏览器实际访问的来源。

默认 Web 不开放命令审批和管理路由。按需为后端设置随机 `DOGO_WEB_ADMIN_TOKEN`（至少 32 位，无空格），所有 HTTP 路由随即需要 Bearer 认证。仅在可信本地站点输入管理令牌，避免配置不可信来源。管理模式可在当前会话查看审批、依赖、修改选择与计划，并配置模型、助手执行设置、终端和技能。macOS 钥匙串、系统菜单、应用更新与原生多窗口由桌面管理。

## HTTP API

用 `curl http://127.0.0.1:8787/api/agents` 可以直接读取助手列表及 `default_agent_id`。前端通过 [api.js](apps/web/public/api.js) 调用同一组 JSON 接口。会话路由如下，助手设置和 MCP 路由见下文。

| HTTP 路由 | 请求和响应 |
| --- | --- |
| `GET /api/conversations?agent_id={id}` | 获取该助手当前负责的会话列表，返回 `{"conversations":[...]}`。 |
| `GET /api/conversations?participant_agent_id={id}` | 获取该助手曾经完成过回合的会话。可叠加项目条件。 |
| `GET /api/projects`、`POST /api/projects` | 列出项目，或用 `{"name":"DogOHarness","workspace_root":"/path/to/dogoharness"}` 创建项目。工作目录可省略。 |
| `GET /api/conversations?agent_id={id}&search={text}` | 在指定范围搜索会话标题和可见问答，排除内部工具记录。 |
| `GET /api/conversations?project_id={id}` | 查看这个项目下所有助手的会话。同时传入 `agent_id` 可缩小到一个助手。 |
| `POST /api/conversations` | 发送 `{"agent_id":1,"project_id":2}`。返回 `id`、`default_agent_id`、`project_id` 和 `title`。省略项目时创建无项目会话。 |
| `POST /api/conversations/{id}/turns` | 发送 `{"message":"你好"}` 入队。可选 `agent_id` 指定助手，`workspace_id` 指定目录，`workflow: true` 启动流程，`inference` 携带本轮 `model` 和 `effort`。可选 `request_id`，同一会话重复提交相同内容返回原回执，内容改变返回 409。受理后返回 202 和 `run_id`、`duplicate`。 |
| `POST /api/conversations/{id}/turns/{turn}/steer` | 发送 `{"message":"只看登录模块","request_id":"edit-1"}`，向正在执行的指定回合补充指令。管理端可附带与普通消息相同的 images 数组。返回 202 和原 `run_id`。可选请求编号在同一回合内去重。过期、排队或已停止的目标返回 409。 |
| `GET /api/conversations/{id}/progress` | 返回 `turns` 和 `last_failure`。`commentary` 是最近的进展说明，管理端还可见当前动作 `activity` 和暂停请求 `pausing`。队首的 `can_steer` 表示可否引导，`steering` 按受理顺序列出补充指令和等待状态 `pending`。 |
| `GET /api/conversations/{id}/messages` | 接受 `limit`、`before`，返回会话、消息、进度和可选的 `earlier` 游标。协作回合带 `collaboration` 进度，管理端还可见待恢复的协作 `recovery` 或已暂停的普通任务 `paused`。 |
| `GET /api/conversations/{id}/events` | SSE 由运行事件唤醒并推送变化的进度和完成版本，断线重连时重新发送快照。 |
| `GET`、`PUT /api/agents/{id}/execution` | 管理模式读取执行设置和临时授权，或提交含 `revision` 的执行设置。用 `DELETE /api/agents/{id}/execution/{grant}` 撤销一条授权。 |
| `GET /api/processes`、`POST /api/processes/{tid}` | 核心管理接口。列出进程或执行 `read`、`stop`、`forget`。项目路径加 `/projects/{id}` 前缀，如 `/api/projects/{id}/processes`。 |
| `GET`、`POST /api/terminals`、`POST /api/terminals/{tid}` | 交互终端插件提供列表、启动、输入及进程操作。项目路径为 `/api/projects/{id}/terminals`。 |
| `GET /api/tasks?chat={id}` | 管理模式按会话读取计划和调度信息。启用计划插件后可用 POST 新建计划。核心用 PUT 通过 `{project, priority}` 更新项目排队优先级。 |
| `GET /api/conversations/{id}/runs?run_id={run}` | 按本会话的任务编号读取执行记录，省略参数可读取全部。管理端的 `offset_ms` 为相对首步的开始时间，`span_ms` 为包含等待的总时长。 |
| `POST /api/conversations/{id}/runs/{run}/pause` | 在当前步骤结束后暂停。对应的 `resume` 可携带返工目标 `rework: {id, revision, feedback}`。 |
| `GET /api/conversations/{id}/runs/{run}/graph` | 核心可查看任务图与执行尝试。启用协作后可向同一路径 `POST` 追加、编辑、反馈和停止。 |
| `POST /api/conversations/{id}/runs/{run}/graph/{node}/promote` | 经验复用插件用 `name` 和节点 `revision` 将已完成的临时角色保存为固定助手，不继承工具授权。 |
| `GET /api/conversations/{id}/runs/{run}/skill` | 经验复用插件生成技能草稿。默认返回操作步骤，`?format=workflow` 提取流程。确认后另行安装。 |
| `POST /api/delivery/check` | 交付插件检查回复文本。如 `{"text":"示例","check":{"path":"reply.md","validators":[{"kind":"non_empty"}]}}`，返回 `passed` 和 `report`。不访问文件或运行命令。 |
| `GET /api/conversations/{id}/runs/{run}/changes` | 管理端按文件查看完整差异。仅启用变更审阅插件时可向同一路径 `POST` 文件版本及保留的变更段，关闭后写请求返回 405。 |
| `POST /api/conversations/{id}/messages` | 发送同样的消息体，等待这个回合完成后返回会话快照。 |
| `DELETE /api/conversations/{id}/turns/{turn}` | 停止指定回合或撤回排队消息，返回 204。 |
| `PATCH /api/conversations/{id}` | 发送 `{"title":"新标题"}` 改名，或 `{"default_agent_id":2}` 交接给另一位助手。返回更新后的会话。 |
| `PUT /api/agents/{id}/default`、`POST /api/agents/{id}/copy`、`DELETE /api/agents/{id}` | 设置默认助手、复制配置或删除助手，保留历史署名。 |
| `PUT /api/projects/{id}`、`PUT /api/projects/{id}/default-workspace` | 分别传 `name` 重命名或传 `root` 设置默认目录，旧目录保留。 |
| `DELETE /api/projects/{id}` | 传 `{"confirm":true}` 删除项目，保留会话和项目文件。 |
| `PATCH /api/conversations/{id}` | 单独提交整理操作。用 `project_id` 迁入项目，传 `null` 移出。用 `pinned` 置顶、`archived` 归档。列表用 `archived=true` 查看归档。 |
| `GET /api/conversations/{id}/markdown` | 返回 `markdown` 正文，保存位置由客户端选择。 |
| `POST /api/conversations/{id}/fork` | 管理端传 `position`、`original`、`agent_id` 和可选的 `project_id`，生成提问前的独立会话，随后按普通流程发送新问题。 |
| `DELETE /api/conversations/{id}` | 删除会话，返回 204。仍有待处理回合时返回 409。 |

## 助手和会话历史

桌面端从输入框右下角切换助手，在设置中管理助手。每个助手有自己的模型 ID、指令和可编辑的私有记忆（最多 4000 个字符）。同一助手的多个会话共用这些设置，各自保留聊天历史。每个模型引用使用全局配置中的对应连接。首次启动或升级时，程序用 `LLM_MODEL` 初始化「默认助手」，更早版本未指定助手的会话归入该助手。

会话有一个默认助手。发送时可以临时点名其他助手，只改变这一轮的执行者。要交接后续工作，在已打开会话的菜单中选择接手助手。当前项目和聊天历史继续共用。例如，A 起草后，临时点名 B 审查，下一轮仍默认交给 A。通过会话菜单交接给 B 之后，普通发送由 B 处理。

入队时记录执行者 ID。交接对之后受理的普通消息生效，此前已排队的回合继续交给当时选中的助手。后台开始执行时才读取该助手的设置。该回合的工具循环沿用相同的模型、指令和私有记忆，已经排队的下一条消息在开始时读取最新配置。指令和记忆通过 Responses 的 `instructions` 或 Chat Completions 的系统消息传入，每条持久化消息记录本轮执行者 ID，页面据此显示实际回复者的名字。其他助手接手时，仅交接可见问答，原始工具记录与内部推理字段不会传过去。没有来源标记的历史也只沿用正文。用户消息上的 `agent_id` 表示该轮的接收助手。升级时，旧消息的署名来自会话原先的助手。

`GET /api/agents` 列出助手，`POST /api/agents` 创建助手。`GET /api/agents/{id}` 返回完整设置，保存时用 `PUT` 提交设置及读取时的 `revision`。其他标签页保存了该助手，或助手自己更新了记忆，编辑窗口会提示版本变化并保留当前输入。提交旧版本返回 409。创建会话时省略助手 ID 会使用默认助手。查询会话列表时省略所有筛选条件会列出默认助手的历史。桌面侧栏使用 ?all_scopes=true 一次获取所有助手的顶层会话，?ordinary=true 只查询未关联项目的会话。

点击「新建对话」打开空白页，通常在发送第一条消息时创建会话。桌面端在未发送的草稿页再次按 ⌘N 会先建立空会话保存原草稿，正文只保存在本机，不会调用模型。左侧「历史会话」可以切换回来继续聊，标题默认取自首次保留在会话里的提问。标题旁的「⋯」可以交接、重命名或删除会话。

不同会话可以同时进行。正在回复时，桌面和网页提供三种操作。

| 操作 | 何时生效 | 会话里保留什么 |
| --- | --- | --- |
| 排队（桌面 ⌘ + 回车，网页回车） | 排到本轮之后，按顺序开启新任务 | 独立的问答。尚未开始时可撤回 |
| 引导本轮（桌面可引导时按回车） | 主助手下次推理时生效。当前请求返回后丢弃过期答复，跳过尚未执行的调用，主助手待批操作的旧审批失效 | 原问题、按顺序追加的用户指令和最终回答归入同一轮 |
| 停止 | 停止指定任务，后面的排队消息照常执行 | 原问题、补充指令、已生成的正文和中断状态保留在会话历史中。即使没有收到首个字，也可以直接追问 |

停止后，直接发「继续」或「只讲刚才的第二点」即可。模型会根据会话历史理解新消息。中断记录受助手的历史范围和上下文窗口限制。允许读取工具历史时，模型也能看到之前的调用、已取得的结果和结果未知的提示。撤回尚未开始的排队消息不会留下对话记录。

引导沿用当前助手、模型、工作目录和权限。正在执行的工具和子任务不会被改写，已发出的外部操作可能仍然生效。收到指令时如果模型正在生成，界面会显示等待生效。已经请求暂停、停止或开始收尾时，不再接收新指令。

关闭标签页后，已受理的消息仍会执行。重新打开会话可以看到进度，服务重启会保留 SQLite 历史，把中断的任务和原队列标记为「已中断」，不会自动重放。每个数据库同时由一个 DogO 服务调度。

最近一次失败的原因和原文可在接下来的 5 分钟内从多个页面查看。该会话下次成功入队会清除这条提示，进程最多保留 64 个会话的失败记录。

可用 `DOGO_MAX_MODEL_CONCURRENCY` 设置同时请求模型的上限，默认 2。等待工具时会释放模型名额。`DOGO_MAX_UNFINISHED_TURNS` 控制所有会话合计可以受理的回合数，包含运行和排队中的回合，默认 16。达到上限时，新提交返回 HTTP 503，网页保留输入供稍后重试。

SQLite 文件默认保存在启动目录的 `dogoharness.sqlite3`，可以通过环境变量 `DOGO_DB_PATH` 指定文件路径。`conversations` 表每行是一段会话，`messages` 表按顺序保存用户消息、助手回复、工具调用和工具结果。成功后统一写入完整回合。主动停止时只保存可见内容并用 `stopped_run` 关联原任务。[crates/dogo-harness/src/session/](crates/dogo-harness/src/session/) 定义内存中的会话和消息操作。[crates/dogo-storage/src/sqlite/](crates/dogo-storage/src/sqlite/) 管理 SQLite 连接，按会话、助手、工具分开读写。

## 项目与内置工具

一个会话有共享历史、一个可交接的默认助手，以及可选的所属项目。按助手浏览可区分「当前负责」和「曾经参与」，按项目浏览则列出项目中的会话。首次发送时确定项目，切换项目会开启另一段对话。通过会话菜单显式移动时保留对话正文，旧任务不能再恢复或写回。助手的模型、记忆和 MCP 授权随助手跨项目使用。

创建项目时可填写本机已有目录的绝对路径，也可留空，只用项目组织会话。有目录的项目可以使用助手已开启的文件工具。同一助手在两个项目里读取 `README.md` 时，分别读取两个根目录下的文件。显式选择优先于项目默认目录。仅有一个目录时自动使用它。项目未绑定目录，或有多个目录且既未指定默认目录也未手动选择时，可以正常聊天，文件和命令工具不可用。已选的工作目录失效时，任务不会切到其他目录。

**普通会话**共用后端的 `~/Documents/DogO`，首次启动时自动创建。可在后端环境或桌面数据目录的 `.env` 里设置 `DOGO_DEFAULT_WORKSPACE=/绝对路径` 并重启。建议使用专用目录，避免混入密钥和数据库。多个会话会看到同一批文件，重要任务可选择独立项目目录。运行记录保存实际目录 ID，变更默认目录后不会将旧任务的写入或临时授权改指新目录。

**从项目权限矩阵升级**时，同一助手在任一项目中明确禁用的工具会先对该助手关闭。原来禁用 MCP 的助手保留连接配置，已授权的 MCP 工具需重新勾选。曾强制隔离或指定外部执行目标的助手会关闭命令并预设隔离。旧的命令白名单、外部目标、文件传输清单、子任务专用开关及临时授权不会自动继承，请在助手设置中按需重设。自定义工具调用策略中的 `project_id` 需改为实际的 `workspace_id`，两者的编号不可直接互换。

在「设置 → 助手与技能」选定助手，打开工具权限。文件、命令和委派等工具按需分别授权。聊天记录展示工具执行后的最终回答，调用过程保留在会话执行记录中。

| 工具 | 开启后的能力 |
| --- | --- |
| `run_command` | 在桌面项目会话中申请命令执行权限。可选择自动放行当前目录查询，默认关闭。详见[桌面命令审批](#桌面命令审批)。 |
| `delegate_task` | 向获准的固定助手委派任务，返回最终答复。基础委派只读，按父子共同授权执行，默认关闭。 |
| `memory_update` | 更新本助手的完整私有笔记，最多 4000 字符。后续回合读取新笔记。如果执行期间其他会话或用户先改了笔记，本次写入返回冲突。 |
| `search_files` | 读取权限下的字面量检索。`path` 可指定文件或子目录。`files_only: true` 可按路径筛选，空查询列文件。跳过隐藏项及常见依赖目录，最多 50 项，覆盖不完整时检查 `truncated`。 |
| `read_file` | 读取最多 2 MiB 的 UTF-8 文件，单次返回最多 64 KiB。可指定 `start_line`、`end_line`，从 1 开始且含结束行。 |
| `load_skill` | 按名称载入助手有权使用的项目或桌面全局 `SKILL.md`。 |
| `write_file` | 按需创建目录并写入 UTF-8 文件，单次最多 64 KiB。替换已有文件前，同一执行者必须在当前任务完整读取它。 |
| `move_file`、`delete_file` | 先完整读取，再以版本校验移动或删除。 |
| `edit_file` | 需读写权限。读取后唯一匹配 `old_text` 并替换为 `new_text`，片段各最多 64 KiB。 |
| `edit_range` | 需读写权限且必须完整读取当前版本。用 `start_text` 和 `end_text` 定位替换范围，替换为 `new_text`。两端须唯一、顺序正确且不重叠，替换包含两端，范围和新内容各最多 64 KiB。 |

### 桌面全局技能

1. 在「设置 → 助手与技能 → 技能管理 → 安装全局技能」导入或编写 `SKILL.md`，例如 `personal-knowledge`。安装写入 DogO 数据目录的 `skills/personal-knowledge/SKILL.md`，不会同步原文件或导入相邻脚本、笔记。
2. 打开「读取工作目录中的文件」，勾选 `$global/personal-knowledge` 和它的依赖，保存助手。切换到其他助手时单独授权。普通会话从默认工作目录读取文件，不会自动切换到某个项目。
3. 自动模式会列出已绑定的全局技能和当前目录发现的项目技能。仅所选模式限制两个来源，固定载入会主动附上正文，关闭模式不提供任何技能。全局技能和项目技能独立校验依赖，同名也不会互相替代。
4. 取消勾选并保存可解除当前助手的绑定。卸载会移除共享文件，保留各助手按名称保存的选择，同名重装会恢复关联。已进入模型上下文或会话历史的内容不随卸载清除。

### 项目技能

在工作区创建 `.agents/skills/<名称>/SKILL.md` 或 `.skills/<名称>/SKILL.md`。同名时优先使用前者。开启读取权限后，模型会看到技能名称和描述，可按任务需要调用 `load_skill`。在消息中写 `$名称` 可直接引用技能。单个文件上限为 64 KiB，每次显式引用的正文合计上限为 16 KiB，超过后仍可按名称读取。 在技能管理器安装或更新带有 `version` 和 `requires` 的技能时，会核对依赖版本、循环引用和原版本。开启经验复用后可从成功任务提取草稿，编辑后再安装。流程技能的执行还需协作功能。

文件工具只使用本次任务选择的工作目录。模型使用相对路径，例如 `docs/note.txt`。文件工具逐级打开授权目录内的路径，拒绝绝对路径、上级目录、符号链接及多重硬链接文件。越界请求会作为工具错误回传给模型。这个目录约束内置文件工具，外部 MCP 使用其进程权限或远端凭据。

文件修改提交前再次核对读取时的内容摘要。检测到外部修改会拒绝写入，并要求重新读取。桌面执行记录保留变更区域摘要，每侧最多 100 行和 8 KiB。外部编辑器不受 DogO 进程内锁约束，最终核对和重命名之间仍有极短的竞争窗口。命令与外部工具引起的改动不在此预览内。

工具调用产生的记忆或文件写入在工具成功时生效。停止回合或后续模型请求失败时，这些已完成的操作仍会保留。取消与文件的最终替换互斥，取消先到时会丢弃临时写入。桌面的「会话执行记录」保留目标文件、命令、目录和已取得的命令输出。中断时仍待审批的命令显示「未执行」，已发出且没有结果的工具显示「结果未知」。

## 扩展助手能力

在技能管理的「起始模板」中选择[个人知识库](extensions/knowledge/SKILL.md)或[待办管理](extensions/todo/SKILL.md)，检查正文后再安装。前者用 `knowledge/INDEX.md` 索引 Markdown 笔记，后者维护 `TODO.md`。两者只使用当前助手已有的文件工具和本轮授权的工作目录。安装模板不会创建数据、开启写权限或自动设置提醒。全局技能仍需显式绑定到助手。

如果需要跨项目的独立数据服务，可以把 `SKILL.md`、MCP 服务和测试放在同一个独立项目里。全局技能说明何时查询和写入，服务自己管理独立的数据目录，暴露查询、新增、更新、删除工具。桌面端在「设置 → MCP 服务」给同一个助手绑定该服务，按需授权各个工具。普通会话也能使用，无需将知识库设为项目。写操作的版本检查、确认与撤销由服务实现，DogO 的项目文件回滚不覆盖外部改动。

退出时先移除对应助手的 MCP 绑定与授权，再取消技能绑定，按需卸载技能。保留知识库数据。模板的[分发和移除](docs/architecture.md#分发可选扩展)与 MCP 授权各自独立。如需由 DogO 原生执行操作，可复用已有权限和执行效果，在[内置工具表](crates/dogo-harness/src/tools/builtin/mod.rs)注册处理函数。扩展权限的步骤见[开发说明](docs/architecture.md#需要-dogo-原生执行的工具)。

### 本机 WorkBuddy 和 Grok 助手

1. 在终端执行 `codebuddy` 按提示登录（[WorkBuddy Code CLI 入门](https://www.codebuddy.cn/docs/cli/quickstart)），另执行 `grok login`。分别执行 `command -v codebuddy` 和 `command -v grok` 找到可执行文件。WorkBuddy 走独立的 CodeBuddy CLI，不直接操控桌面应用。
2. 打开「设置 → 命令行助手 → 打开数据目录」，在该目录的 `.env` 写入对应绝对路径，键名为 `DOGO_WORKBUDDY_CLI` 和 `DOGO_GROK_CLI`。只用其中一个时只配置对应变量。不要写密钥，更新 CLI 改变路径后要同步修改并重启 DogO。
3. 重启后在同一页点击「创建独立助手」。用户可以为每个 WorkBuddy 助手选择不同的模型，已有助手点「选择模型」即可修改。选择「WorkBuddy · 默认」会沿用 CodeBuddy 的默认设置。只想临时切换时，在聊天栏的「仅本次发送 · 主助手」里选模型。
4. 每次调用在临时目录启动进程，输入包含助手指令、已启用的记忆和选定对话文本。默认配置的两个助手关闭技能与共享记忆。无 DogO 工具调用、项目目录传递或桌面应用会话继承。外部 CLI 以本机用户身份运行，仍会使用自己的配置并可能向服务商发送内容、消耗额度。只配置可信程序。单次超时 120 秒。

本机桌面服务启动时读取一次 `codebuddy --help` 中的模型列表。列表读取失败或 CLI 未声明模型时仍保留默认选项。更新 CLI 后重启 DogO 可刷新列表。`cli/workbuddy` 跟随默认模型，`cli/workbuddy/<模型 ID>` 在调用时传入 `--model <模型 ID>`。DogO 不预查账号权限或试调模型。指定模型被拒绝时会提示失败，可自行调整，DogO 不会自动换用其他模型。

如需委派给这两个助手，在主助手的「工具权限」中开启委派，打开「手动指定固定助手」并勾选目标。默认允许的协作成员不包含命令行助手。

如需让其他助手把某个外部操作当作工具调用，可用专用 MCP 服务限定调用范围，并在「设置 → MCP 服务」逐项授权。Skill 可以说明何时使用工具，注册新模型需要推理适配或 API 连接。

## MCP 服务

在当前助手的侧栏点击「添加服务」。每个助手独立管理绑定、活动连接和工具授权。两个助手可以用相同的服务名连接不同的进程或远端账号。

- **stdio** 使用命令、参数及可选工作目录和环境变量。可以用 `python3` 启动 `crates/dogo-mcp/examples/mcp_demo.py`。
- **Streamable HTTP** 使用服务地址、可选 Bearer Token 或自定义请求头。运行 `python3 crates/dogo-mcp/examples/mcp_http_demo.py` 可在本机测试 `http://127.0.0.1:8765/mcp`。

切换助手或刷新页面时，已有服务的工具授权区默认折叠。首次连接或发现新增工具时，对应服务会自动展开。勾选需要的工具，或点「全选」。例如把演示服务命名为 `local`，勾选 `demo_code` 后可在对话中要求助手调用 `mcp__local__demo_code`。同一连接配置重新发现的同名工具沿用已保存的授权。更换连接参数后须重新授权，新增工具默认关闭。远端暂时撤下的已授权工具显示「暂未提供」，仍可取消授权。 可按服务限制并发调用数，健康检查重新读取工具列表。自动重连仅在进程内配置仍可用且非主动断开时尝试。

| 卡片操作 | 效果 |
| --- | --- |
| 断开 | 关闭活动连接、释放连接配置，保留绑定及授权。 |
| 配置并连接 | 在待连接状态补填命令或凭据，连接成功后恢复已勾选的工具。 |
| 重连 / 编辑 | 使用进程内现有配置重新握手，或提交一份新配置。新连接成功后才替换原连接。 |
| 移除 | 关闭连接并删除当前助手的这条绑定和授权。 |

SQLite 保存服务名、传输类型、工具清单和授权。命令参数、环境变量、URL、Token、请求头只用于连接，进程重启后卡片显示「待连接」。桌面端可勾选「在钥匙串中记住连接配置」，重启后点击「重连」即可恢复。未保存时可点击「配置」重新输入。服务菜单可以忘记已记住的配置。标签页之间按助手同步连接和勾选状态。

Agent Loop 在每次请求模型前生成一次工具快照。执行时再次核对权限及当前连接，撤权后拒绝尚未发出的调用。连接参数的摘要用于核对授权，不能识别同一路径上原地替换的可执行文件。命令通过审批后还会再次核对目录关联和命令权限。等待回包时断开，模型会收到「执行结果未知」。同一会话内再次发起同名、同参数的 MCP 写入需[单次确认](docs/规划/工具调用策略.md#mcp-写入失去回执)，缺少审批通道时不发送。内置 `read_file` 和声明了 `readOnlyHint: true` 的 MCP 工具可并行，服务设置 `supports_parallel_tool_calls` 可显式允许整个服务并行。每批结果按调用顺序回传，单次 MCP 调用的超时为 30 秒。

工具接口以 `/api/agents/{id}` 为前缀。

| 路由 | 操作 |
| --- | --- |
| `GET /tools`、`PUT /tools` | 读取或保存助手的内置工具开关。保存时携带读取到的 `revision`。 |
| `GET /mcp/servers`、`POST /mcp/servers` | 查看绑定，或提交服务名与连接参数进行首次连接。 |
| `PUT /mcp/servers/{binding}`、`DELETE /mcp/servers/{binding}` | 按绑定 ID 重新配置并连接，或移除绑定。 |
| `POST /mcp/servers/{binding}/disconnect`、`POST /mcp/servers/{binding}/reconnect` | 断开，或复用进程内已有的配置重连。 |
| `PATCH /mcp/servers/{binding}/tools` | 用 `{"revision":1,"tools":{"mcp__local__demo_code":true}}` 修改指定项。空更新或重复勾选保留当前版本，提交旧版本返回 409。 |

stdio 子进程继承基础环境和显式填写的变量，使用配置的工作目录解析相对路径。Streamable HTTP 支持 JSON 与 SSE 响应。

## 工具委派和独立子会话

固定助手的单次只读委派由 Harness 提供，无需启用插件。模型每批最多委派一次，可以收到结果后再委派。只向子助手传递任务文本，子助手使用自己的指令与模型，在父子共同授权下读取文件，不能写入、执行命令、调用 MCP 或再次委派。主助手等待期间释放模型并发名额。会话选「只读」时仍禁用委派。

委派开关和成员名单沿用已保存的设置。默认候选是其他非 CLI 助手，可在「工具权限 → 手动指定固定助手」中收窄范围或明确允许 CLI。Web 端在工具权限中开启委派，在编辑助手时设置职责与成员名单。子任务可能由不同的模型服务处理。

B 成功后，A 收到子会话 ID、执行助手 ID 和最终答复，再决定如何回答用户。父会话里只有 A 的回复署名；展开委派记录可查看 B 的独立对话。父回合被停止时，仍在执行的子任务会一起取消；已经完成的子记录会保留，删除父会话会一并清理。

同时启用协作和交付插件后，主助手具备工作目录读写权限时的委派、同一响应中的并行委派均使用独立副本。出现文件变更时须先通过主助手审查才能写回。同一轮最多建立一张协作任务图。协作中的第二层只读咨询需双方开启第二层，禁止循环。

## 独立运行一个助手

在仓库根目录运行以下示例。准备好 Rust 依赖后可以加 `--offline` 运行。

```sh
cargo run --locked -p dogo-agent --example two_tools
```

[示例](crates/dogo-agent/examples/two_tools.rs)使用一个按固定顺序发出请求的测试模型。第一次请求调用 `unit_price` 查到单价 15，第二次把单价交给 `subtotal` 计算 3 本的总价，第三次根据返回值回答“3 本笔记本共 45 元。”这是一个用户回合、三步推理、两次工具调用。无需配置密钥、项目或数据库。

只接一个模型和几项已授权的工具时，使用 [Agent](crates/dogo-agent/src/agent.rs)。需要连接 Chat Completions、Responses 或 oMLX 时，启用 `dogo-ai` 的 `http` 特性，参照[协议集成测试](apps/server/tests/agent_protocol.rs)创建 `HttpModel`。使用 `Agent::run_with_events` 可观察推理和工具执行，参见[事件与错误处理](docs/architecture.md#观察控制与工具结果)。实际 DogO 使用[宿主会话](crates/dogo-harness/src/runtime/turn/step/mod.rs)接入同一套循环，保留审批、撤权、恢复和独立复核。

## 在 DogO 宿主中提交一次运行

本地 Rust 调用方不需要启动桌面窗口或 HTTP 服务。创建好现有 `RunService` 后，通过统一入口提交并取得运行句柄。

```rust
use dogo_harness::runs::RunRequest;

let run = service.run(conversation_id, RunRequest::new("检查报告"))?;
let mut events = run.subscribe();
let snapshot = run.wait().await?;
```

`RunHandle` 可以等待、取消、暂停、追加指令、决定审批、恢复和订阅。丢弃句柄或订阅者不会取消任务。运行事件按序号提供排队、启动、步骤、推理、公开正文、工具、审批和终态；模型完整回复、工具参数与输出原文不会进入事件。已受理运行可用 `service.attach(conversation_id, run_id)` 接回；传输层可用 `service.subscribe()` 订阅不保留历史的服务级唤醒事件。完整语义见[统一调用入口、运行句柄与事件](docs/architecture.md#统一调用入口运行句柄与事件)。

## 沿一个回合读源码

1. [会话接口](apps/server/src/api/turns.rs) 把请求交给 [RunService::run](crates/dogo-harness/src/runtime/submit.rs)。受理时核对重复请求和工作目录，记录执行助手，按会话加入[队列](crates/dogo-harness/src/runtime/queue.rs)。
2. [run_queue](crates/dogo-harness/src/runtime/worker.rs) 在轮到这条消息时加载最新历史和助手设置，再把执行交给 [TurnRunner](crates/dogo-harness/src/runtime/turn/mod.rs)。
3. [通用循环](crates/dogo-agent/src/runtime.rs)请 [Session](crates/dogo-harness/src/runtime/turn/step/mod.rs) 准备输入，调用模型并校验响应。Session 判断整批操作是否允许，普通工具交给[执行分派](crates/dogo-harness/src/tools/dispatch.rs)，需要分工时才进入[协作流程](plugins/collaboration/runtime/workflow.rs)。循环按调用 ID 回填结果并继续推理。
4. [worker](crates/dogo-harness/src/runtime/worker.rs) 在结束时核对取消状态，保存本轮新增记录。需要发布的候选文件由 [Publication](crates/dogo-harness/src/project/publication.rs) 在提交前复核权限。完成后才调度同一会话的下一条消息。

不同改动该落在哪一层、如何新增 Skill 和内置工具，见[开发分层](docs/architecture.md)。[分层测试](apps/server/tests/layers.rs) 随 `cargo test` 一起运行。

## 测试

`cargo test` 使用临时 SQLite 和本机模拟服务测试完整对话流程。[并行协作测试](apps/server/tests/parallel_flow.py) 用同步等待验证两个请求确实重叠，并检查副本、合并、撤权、取消与冲突恢复。要同时运行双标签页回归，在 Node.js 可加载 `playwright` 且已安装 Chromium 的环境运行 `DOGO_BROWSER_TESTS=1 cargo test`。也可用 `PLAYWRIGHT_CHROMIUM_EXECUTABLE` 指定本机 Chromium 或 Edge 的可执行文件。

[混合协作测试](apps/server/tests/hybrid_flow.py) 覆盖流程优先级、角色隔离、定向返工、临时角色转存、实际 MCP 调用和命令审批。用本地 oMLX 实测时，先完成 `cargo build`，再按本机模型 ID 运行下列命令。用例在临时项目和独立数据库里执行。编码用例要求两位助手分别修复已有 Python 函数，独立审查合并后，测试脚本先比对允许的语法树，再用 441 组输入运行验证。MCP 用例启动本机示例服务，检查临时助手只调用一次、固定助手准确提取结果及核心助手汇总。

```sh
TEST_OMLX_MODEL=Qwen4-35B-A3B-oQ4e-mtp python3 apps/server/tests/live_hybrid.py target/debug/dogoharness direct adhoc plan review write delivery code
TEST_OMLX_MODEL=Qwen4-35B-A3B-oQ4e-mtp python3 apps/server/tests/live_hybrid.py target/debug/dogoharness mcp
```

可选扩展的测试独立运行，见[写作扩展测试](extensions/writing/README.md#测试)。
