# DogO Harness

DogO 是 macOS 原生 Agent 客户端。SwiftUI 通过私有标准输入输出管道启动随应用打包的 Rust 服务，服务不开放浏览器端口。

[客户端](apps/desktop) · [本地服务](apps/server) · [Harness](crates/dogo-harness) · [上下文压缩插件](plugins/compression) · [开发分层](docs/architecture.md)

旧版工作流、已归档的插件、浏览器客户端和配套测试保存在分支 `archive/plugins-web-c4cbbbb`。历史规划与验收记录描述的是对应时期的构建。

## macOS 原生客户端

在「设置 → 助手与技能 → …」管理默认助手、复制和删除。右键侧栏项目打开「项目设置」管理名称、关联目录和默认目录，使用会话菜单移动、置顶、归档和导出。悬停在提问上可以从该处分支重答。备份与恢复见「设置 → 本地数据」。详见[管理入口、备份范围和后续待办](docs/规划/最小Harness基础管理与对话待办.md)。

macOS 14 及以上。源码开发需要 Command Line Tools、Rust、Cargo 和 Python 3。构建优先使用项目内的 `target/toolchain/rust/bin`。`./DogO.command` 构建、安装并打开 `/Applications/DogO.app`，更新前先退出旧实例。普通构建只在 `target/desktop-build/` 缓存签名内容，显式运行独立发布脚本仍会在指定目录生成应用包。首次安装可直接运行以下命令。

```sh
./apps/desktop/build.sh
./apps/desktop/install.sh
open /Applications/DogO.app
```

开发版使用新建的数据目录，当前数据结构不迁移旧数据库和旧供应商配置。默认目录为 `~/Library/Application Support/DogO-Harness`，包含 `.env`、SQLite、模型连接和窗口草稿。可用 `DOGO_DATA_DIR` 指定其他绝对路径。重新安装不会清空已有目录。无模型时可先进入全局模型面板添加连接。

`LLM_API_URL` 的路径以 `/chat/completions` 结尾时使用 Chat Completions，其余路径使用 Responses。两种网关均可搭配本机 oMLX。先启动 oMLX，将 `http://127.0.0.1:8000/v1/models` 返回的模型 ID 写入 `DOGO_OMLX_MODEL`，端口由 `DOGO_OMLX_PORT` 指定，默认 8000。配置后本地助手成为启动默认助手。模型名以 `omlx/` 开头时，Rust 去掉前缀，只访问本机回环地址，不携带远程密钥。客户端显示本地流式回复，支持停止生成。

oMLX 请求连接上限为 10 秒，等待首个正文、推理或工具增量最多 30 分钟。开始输出后，每次有效增量重置 180 秒空闲计时。缓存未命中时，oMLX 可能需要重新计算历史前缀。DogO 无法直接判断 GDN 检查点是否存在。

只使用本地模型时，`.env` 只需设置 `DOGO_OMLX_MODEL`。使用非默认端口时再设置 `DOGO_OMLX_PORT`。删除或注释示例中的三个 `LLM_` 配置项即可，无需提供网关密钥。如果旧助手选用的模型已移除，发送消息时会提示到助手设置中重新选择。

### Computer Use

标准版内嵌 [Cua Driver 桌面插件](plugins/computer-use/README.md)，首次构建会下载并验证对应架构的签名程序。在「助手管理 → 编辑助手 → 工具权限」按助手启用。升级沿用已有开关。开启后助手可直接调用驱动的全部工具，包括浏览器、剪贴板与脚本，定时运行和受委派时也适用。文件与命令的只读权限不限制桌面操作。窗口内容或截图可能发给当前模型。

### 会话协作室

在会话右上角点「协作室」，选 2–4 个席位，可分别设置助手、模型和分工。先试「独立对照」，勾选想共享的会话正文，输入议题。看过匿名回答后可揭晓作者、单独追问或请首席成员综合。也可用「圆桌讨论」分角度作答，或用「接力审稿」逐人修订。

整段回答或选段都能写入共创稿。「带回会话」只追加到原会话草稿，保留已有文字和附件。讨论按会话保存，随本地备份恢复。标准版默认启用，设置 `DOGO_FEATURE_COLLABORATION=0` 后重启可关闭。

双击 [协作室.command](协作室.command) 可用单独的体验数据打开 DogO，协作室只使用本机 oMLX。详见[插件说明](plugins/collaboration/README.md)和 [HTML 设计对照](docs/规划/多助手协作设计对照.html)。

### 自动触发

在「设置 → 自动触发」添加启动问候或定时计划。默认没有计划。可以选择已有会话或每次新建会话，默认仅显示通知，不调用模型。勾选「允许助手在下轮读取」才会把通知交给接收助手；勾选「触发时调用助手」会直接排队，使用执行时的助手默认权限，仍需遵守工具审批规则。

启动问候按本地日期每天最多一次。定时任务按固定间隔执行，退出应用后不运行，重新启动只补最近一次。可全局暂停、按来源停用或查看最近记录。默认构建还包含 `greeting`、`scheduler` 和 `compression`，可分别用 `DOGO_FEATURE_GREETING=0`、`DOGO_FEATURE_SCHEDULER=0`、`DOGO_FEATURE_COMPRESSION=0` 关闭。

固定助手委派默认同步。明确要求后台咨询时，可让只读子任务独立运行，完成后只通知或让原助手排队汇报。详见[会话投递与回传](docs/规划/会话触发与插件接口.md)。

### 上下文压缩

在数据目录的 `.env` 中设置上述开关后重启应用。用 `DOGO_BUILD=minimal ./apps/desktop/build.sh` 可构建完全不含插件的应用。关闭插件后，仍按助手设置限制历史轮数和输入大小，必要内容放不下时会提示调整上限。原始记录、权限、审批和断点由 Harness 管理。

本地 oMLX 普通对话、追问、恢复和重规划共用上下文预算。`DOGO_OMLX_CONTEXT_TOKENS` 默认 256000，按实际模型窗口配置。文本按约 3 字节/token 估算，另外预留输出和图片空间。默认在约 128K、180K、220K 分级整理旧读取、搜索和命令输出。显式 KiB 和轮数限制仍优先执行。内存保护中止预处理时，仅在无可见输出且能缩小输入时重试一次。完整审查不自动缩减，原始历史和断点保留。

远程模型也会在长对话、追问和断点恢复时整理旧读取、搜索和命令输出。`DOGO_REMOTE_CONTEXT_TOKENS` 默认 256000，作为自动压缩的预算。保留当前问题、补充要求和必要回执，服务商仍按实际模型窗口执行限制。外部 CLI 自行管理上下文。

### 日常使用

桌面侧栏按项目列出会话，支持同时展开多个项目。点击箭头只展开或收起列表，点击项目名称回到最近打开的会话。普通会话独立列在项目下方，汇集所有助手未关联项目的会话。左上方的归档按钮可以切换到归档列表。需要完整记录时，打开「更多 → 会话执行记录」。

长任务执行中，聊天区会展示主助手随工具调用给出的最近一条进展说明。模型自行决定何时说明，系统不会为此单独请求模型。点击「执行追踪」可在独立面板查看当前回合。所有步骤从同一个时间起点绘制，横条重叠代表并行，橙色部分表示审批等待。展开一行可核对调用编号、耗时、用量及已有结果。只有打开追踪或执行详情时才刷新单个任务的明细。

已受理的提问失败后，原文、图片、部分回复和错误留在对话里。展开「思考」可查看模型调用次数、耗时、公开进度和此前错误。点击「从断点重试」沿用原任务，输入框保留正在编辑的草稿。远程连接中断、超时、响应解码失败或临时网关错误最多自动重试两次，已收到可见正文时不自动重发。

远程 Responses 和 Chat Completions 推理的连接时限为 15 秒。从发起请求起等待首个模型增量最多 180 秒，之后连续 120 秒没有新内容才会中断。正文、推理和工具参数的增量都会重新计时，心跳不会续期。持续输出没有固定的请求总时限。非流式 JSON 回包须在首次响应时限内完整读完。

在「执行追踪」展开模型请求可查看失败原因、耗时、响应头和首个增量的到达时间、空闲时长及重试决定。自动重试成功也保留此前失败的诊断。诊断随步骤存入本地 SQLite 的 `run_steps.detail.attempt_errors`，不记录请求地址、凭据或正文。

桌面端普通会话的暂停操作位于输入框「＋」菜单中。暂停请求在后续执行点生效，当前步骤可能完成。任务如果已完成，就直接展示结果。暂停后可在会话里恢复，暂停不会把原消息回填进输入框。

桌面端按 ⌘N 在当前范围新建会话，⌘F 跨项目和普通会话搜索标题与正文。搜索会自动展开命中的项目，清空搜索后恢复之前的展开状态。工作目录优先使用会话选择、项目默认值，然后选用唯一目录或上次选择。目录失效时需要重新选择。一个项目可以关联多个目录，关联、设为默认和解除都在侧栏右键项目的「项目设置」中；输入框下方只切换已关联的目录。

- 回车发送，Shift + 回车换行。任务接受引导时回车补充要求，⌘ + 回车排队。引导沿用运行中的配置。若提交期间任务已结束，保留草稿供确认。
- 输入 `$` 或 `/` 查看技能，按 Tab 接受第一项。附件可逐个移除。文本文件单个最多 40 KiB，发送时拼接成带文件名的 Markdown 代码块。
- 聊天时间线折叠连续读取和搜索，单独显示编辑、命令与委派。每轮展示最近 100 个工具步骤，完整记录见执行追踪。
- 用铅笔编辑历史提问，或在「…」里重新生成。默认保留原对话并在标题下切换分支，也可另存为独立会话。分支只复制原问题之前的可见对话与图片，工具可能重新执行。
- 标准版：悬停提问可从本轮回答后开支线，或剪枝并归档后续讨论。回答旁的「选段开支线」可框选正文，引用仅写入右栏草稿。两栏独立发送、保留各自草稿；左侧提问目录可跳到原问题或并排打开对应支线。
- 标题下「对话树」支持折叠、查看归档和恢复。支线可返回上级或带回结论。「对比与综合」可选同一棵树的 2–4 条讨论；预览展示最近消息，点「综合分析」才会把主线公开正文和所选支线分叉后的公开正文（合计至多 24000 字）送给当前会话默认助手的模型。分析不调用工具，可编辑后追加至草稿。
- 在「执行追踪」展开有文件变更的已结束运行，点「工作区检查点」。选择文件，取消勾选要回退的修改或选择整份回退，核对差异再确认。若文件后来被修改，服务拒绝覆盖。检查点只覆盖记录在案的工具写入，不是目录快照；分支共用工作目录，剪枝不会自动回退文件、命令或外部操作。
- 权限按钮可直达「权限与安全」。会话选择退出应用后保留；完全放行只在当前窗口存活期内有效。运行时聊天栏显示当前任务实际模式。切换模式或选择「跟随助手」后，服务确认才更新当前任务后续步骤和会话选择。已排队的手动任务、待确认操作及手动任务恢复时的原始模式保持不变。后台服务、删除文件、可写 MCP 与委派等仍按规则逐次确认。

切换接收助手时，默认只交接可见问答。要保持会话仅在本机推理，请全程使用本地助手，并注意委派目标和外部工具的配置。

⌘⇧N 打开独立窗口。普通会话和协作室直接显示排版后的回答。在同一条回答内可以跨段落、标题、列表、引用、表格和代码块拖选，按 ⌘C 复制选区。点复制按钮可复制整条回答的可见文字。历史按 30 轮向前加载。可分别开启早期记录摘录与按编号重读、项目笔记共享。笔记只注入当前项目中拥有实际读取权限的助手。

## 桌面图片

在输入框粘贴截图、拖入文件或点「＋」混选图片和 UTF-8 文本文件。每条消息最多 4 张、共 8 MiB。PNG/JPEG 保留原图（可能含拍摄位置等元数据），其他可解码的静态图片转成 PNG。图片按会话保存在 SQLite 中，点击缩略图可查看，删除会话会清理对应图片。执行中可向支持图片的当前模型补图。若无法引导，发送按钮显示「排队」，按下一条消息所选模型判断图片能力。

- 支持视觉的模型直接接收原图，每次最多带入上下文中最近的 4 张、合计 8 MiB。切换模型、连接或工作目录后，在输入框「＋」菜单勾选「本轮共享其他模型或目录的历史图片」才会带入不同范围的历史图片。带图推理不自动换用备用模型。

- ChatGPT 订阅优先读取模型声明的输入类型，旧列表按 GPT-4o、4.1、5、6 系列判断。API 连接在「读取模型列表」时自动记录目录声明的能力（视觉输入、思考档位），换模型或换服务无需改配置。目录不提供能力声明时，仍可在数据目录的 `.env` 中按完整模型 ID 手工声明，如 `DOGO_VISION_MODELS=gateway/home/local-vl,omlx/my-vl`，重启后生效。


纯文本模型无法接收图片。当前构建不包含 OCR。

### 全局模型配置

在「设置 → 全局模型」查看已配置的模型。创建或编辑助手时，只在「模型」下拉框选择。远程 API 地址、密钥和订阅授权均由本机 DogO 统一管理。桌面管道返回模型引用、显示名、来源和可用思考档位；选择模型时同时标明模型名与来源，同名模型来自不同连接也能区分。

- **DeepSeek 与其他 API 网关**沿用 `.env` 的 `LLM_API_URL`、`LLM_API_KEY`、`LLM_MODEL`。同一网关的其他模型填入 `LLM_MODELS`，用逗号分隔。添加其他供应商用 `LLM_PROVIDERS` 和对应的 `LLM_<名称>_API_URL`、`_API_KEY`、`_MODELS`。同名上游模型会按连接分别显示。完整示例见 [.env.example](.env.example)。
- **本机 oMLX** 使用 `DOGO_OMLX_MODEL`，同一服务的其他模型可列入 `DOGO_OMLX_MODELS`。
- **ChatGPT 订阅**在「全局模型」中点击「使用 ChatGPT 登录」，在系统浏览器授予 DogO 订阅推理权限。授权成功后打开助手设置即可选择账号返回的模型。浏览器未回调时，可在面板点击「取消等待」，也可直接关闭面板。取消不会主动撤销已有订阅。也可在本机执行 `/Applications/DogO.app/Contents/MacOS/dogoharness --login-chatgpt`。DogO 通过官方 Responses 接口发送上下文，自行执行已授权的 Skill、MCP 和命令审批。[官方接入文档](https://developers.openai.com/siwc/token-sharing-open-source)
- **断开订阅**可在「全局模型」中操作，或运行 `dogoharness --logout-chatgpt`。DogO 将订阅凭据保存在 `~/.config/dogoharness/chatgpt/` 的仅用户可读写文件，自动续期。
- **Grok** 支持 API Key。设备授权入口需要 xAI 为 DogO 注册的客户端 ID。使用 [xAI 公开授权端点](https://auth.x.ai/.well-known/openid-configuration) 完成设备登录、模型发现和刷新。请核对 [API 计费](https://docs.grok.com/console/billing) 与 [订阅模型权益](https://docs.grok.com/build/agents-window/models-and-pricing)。登录成功本身不能证明推理费由订阅承担。
- **自定义连接** 在全局模型面板配置地址、密钥、模型列表、限流后的备用模型。凭据使用数据库旁的 `.connections` 私有目录存储，文件权限 0600。运行中禁止替换连接。模型请求遇到限流或可重试网关错误会先重试，再按设置切换同供应商的模型。上游没有返回用量时会标明估算。

### 模型订阅与披露

「设置 → 全局模型 → 模型与订阅」把每个 ChatGPT 订阅、xAI OAuth、本机 oMLX 和 API 连接列成卡片，并标出当前载入的来源。点开卡片可以看到它载入的模型，勾选要披露到模型选择器的模型。隐藏的模型仍留在连接配置中，已绑定它的助手可以继续使用，新的选择不会出现它。API 连接的模型由该连接自己的列表决定，卡片只做展示并提供跳转。

本机 oMLX 卡片可以「扫描本机模型」，读取 `http://127.0.0.1:<DOGO_OMLX_PORT>/v1/models`；勾选未写进 `.env` 的模型后会加入本机披露列表。披露范围保存在数据库旁的 `.connections/sources.json`，文件权限 0600。

### 添加 API 和 OpenCode Go

打开「设置 → 全局模型 → API 连接 → 新建连接」，选择服务并填写密钥。点击「读取模型列表」后可搜索、多选，也可直接填模型 ID。保存后在助手或会话中选择模型。

- [OpenCode Go](https://opencode.ai/docs/console/go/) 用已开通 Go 的工作区密钥。按[模型目录](https://opencode.ai/docs/console/api/models/)中声明的协议，分别添加 Chat Completions 和 Responses 连接，后者包含 Go 提供的 GPT 模型。两者可用同一把密钥。目录只列有套餐额度的对应协议对话模型。手填 ID 时省略 `opencode-go/`。DogO 为 Go 请求提供稳定的会话标识。
- [OpenAI API](https://platform.openai.com/docs/api-reference/responses/create) 使用 Platform API Key 和 Responses 接口，与 ChatGPT 订阅登录分开计费。
- [DeepSeek](https://api-docs.deepseek.com/) 和 [OpenRouter](https://openrouter.ai/docs/quickstart) 使用 Chat Completions。OpenRouter 的模型 ID 需保留提供方前缀。
- Go 和 OpenRouter 读取公开目录，不发送密钥。OpenAI 和 DeepSeek 用密钥读取列表。读取目录不会发起推理，也不能保证账号拥有每个模型的调用权限。自定义地址仍需手填模型 ID。

### 扩展本地模型能力

在「设置 → 全局模型 → 模型能力兜底」点击「编辑配置」，直接在 DogO 内修改 JSON，点「保存并应用」即可生效，无需打开其他应用或重启。路径显示在编辑器顶部。通过项目的 `DogO.command` 启动时使用项目根目录的 [`model-capabilities.json`](model-capabilities.json)；直接启动已安装应用时，默认使用应用数据目录下的同名文件。也可用 `DOGO_MODEL_CAPABILITIES` 指定路径。若文件是通过其他方式修改的，可点「重新加载」。

- 上游明确列出的档位（包括明确不支持推理）优先；没有具体档位时，才按本地规则补充。配置不会自动注册模型，也不能验证上游是否接受该档位。
- 按文件顺序使用第一条匹配规则。`sources` 可填 `api`、`chatgpt`、`grok`、`omlx`；`match` 不区分大小写，默认按模型名最后一段匹配，也可写 `vendor/model` 匹配完整上游 ID。可用 `name*`、`*name` 或 `*name*` 做前缀、后缀或包含匹配。
- 例如，在通用规则前插入 `{"sources":["api"],"match":["vendor/new-model"],"efforts":["low","high"],"default_effort":"low"}`。`default_effort` 可省略，填写时必须在 `efforts` 里。文件不应包含 URL、密钥等连接信息。

### 配置日常编码助手

在「设置 → 助手与技能」新建或编辑助手。身份、模型、技能、权限一次保存，任一设置发生版本冲突时保留整个编辑草稿。MCP 连接仍在独立面板管理。角色模板只为新建助手填入职责和建议权限，保存前可调整。

| 入口 | 用法 |
| --- | --- |
| 模型 | 选择全局模型及其支持的思考档位。API 连接的档位来自「读取模型列表」时记录的目录声明；目录未声明档位时按 `model-capabilities.json` 的规则兜底（DeepSeek 的 Chat Completions 会按所选档位传递思考参数，并在同环境的工具循环续传推理字段）。[DeepSeek 思考模式](https://api-docs.deepseek.com/guides/thinking_mode/) |
| 输入框的模式菜单 | 切换当前会话的模型或思考档位。发送后沿用，可选「使用助手默认设置」还原。 |
| 上下文 | 默认仅在执行助手、模型引用、服务地址和工作目录关联相同的情况下续传工具历史。可改为仅对话正文或仅本轮。正文仍可能包含助手主动引用的代码。历史轮数指本轮之前的用户回合数。输入大小按规范化后的指令、消息和工具定义的字节数估算，不等于供应商 Token 数。 |

### 内置工具与 MCP 调用策略

可用 `DOGO_TOOL_POLICY_PATH` 指向一份 JSON 文件，按工具、助手、工作目录 ID 及调用参数依次匹配 `allow`、`deny`、`ask`。默认沿用已有权限。策略要求确认时只允许单次批准，缺少审批通道时阻止执行。详见[配置与验证](docs/规划/工具调用策略.md)、[示例文件](docs/规划/tool-policy.example.json)和[工具体系与插件规划](docs/规划/工具体系与插件演进.md)。

### 桌面命令审批

在「设置 → 权限与安全」配置全局或助手默认模式。输入框可覆盖当前会话，运行中切换会影响之后的工具调用，已经等待确认的操作仍需单独处理。只读模式关闭写入和命令，手动审批逐次确认，工作区信任优先在沙箱执行，完全放行仍受工具授权与强制策略约束。

普通手动审批的宿主命令可访问当前用户权限内的其他文件。可为助手强制启用隔离执行。macOS 使用 sandbox-exec，Linux 使用 bwrap，缺少隔离能力时拒绝执行。隔离命令禁用网络并限制文件访问。前台 Shell 和后台进程管理保留。固定助手可接受单次只读委派。

「助手执行设置与临时授权 → 前台命令执行环境」可选 `docker:python:3.13-alpine`、`vm:实例名`（Multipass）或 `ssh:主机别名`。目标需提供 Linux sh、base64、timeout。Docker 仅使用现有镜像并关闭容器网络。SSH 需要预先配置非交互登录和可信主机密钥。验证主机与实例属于可信测试环境后再批准，远端可访问自身资源和网络。每次执行均需确认，只发送清单中指定的普通文本。返回输出，不同步远端写入。传输中断后需人工核对远端结果。

### 长任务与恢复

当前回合支持停止、暂停和恢复。模型可持续调用工具，直到完成任务、遇到错误或收到停止请求。服务重启后不会重放已发出但结果未知的操作。可复用基线和设置一致的已完成步骤。重复失败会要求模型调整计划，无进展时停止。连续相同工具失败三次会中止。

`DOGO_RUN_SLOTS` 默认为 4，所有项目和普通会话共享执行槽位。单个会话内按提交顺序执行。

### 桌面全局技能

1. 在「设置 → 助手与技能 → 技能管理 → 安装全局技能」导入或编写 `SKILL.md`，例如 `personal-knowledge`。安装写入 DogO 数据目录的 `skills/personal-knowledge/SKILL.md`，不会同步原文件或导入相邻脚本、笔记。
2. 打开「读取工作目录中的文件」，勾选 `$global/personal-knowledge` 和它的依赖，保存助手。切换到其他助手时单独授权。普通会话从默认工作目录读取文件，不会自动切换到某个项目。
3. 自动模式会列出已绑定的全局技能和当前目录发现的项目技能。仅所选模式限制两个来源，固定载入会主动附上正文，关闭模式不提供任何技能。全局技能和项目技能独立校验依赖，同名也不会互相替代。
4. 取消勾选并保存可解除当前助手的绑定。卸载会移除共享文件，保留各助手按名称保存的选择，同名重装会恢复关联。已进入模型上下文或会话历史的内容不随卸载清除。

### 项目技能

在工作区创建 `.agents/skills/<名称>/SKILL.md` 或 `.skills/<名称>/SKILL.md`。同名时优先使用前者。开启读取权限后，模型会看到技能名称和描述，可按任务需要调用 `load_skill`。在消息中写 `$名称` 可直接引用技能。单个文件上限为 64 KiB，每次显式引用的正文合计上限为 16 KiB，超过后仍可按名称读取。 在技能管理器安装或更新带有 `version` 和 `requires` 的技能时，会核对依赖版本、循环引用和原版本。

文件工具只使用本次任务选择的工作目录。模型使用相对路径，例如 `docs/note.txt`。文件工具逐级打开授权目录内的路径，拒绝绝对路径、上级目录、符号链接及多重硬链接文件。越界请求会作为工具错误回传给模型。这个目录约束内置文件工具，外部 MCP 使用其进程权限或远端凭据。

文件修改提交前再次核对读取时的内容摘要。检测到外部修改会拒绝写入，并要求重新读取。桌面执行记录保留变更区域摘要，每侧最多 100 行和 8 KiB。外部编辑器不受 DogO 进程内锁约束，最终核对和重命名之间仍有极短的竞争窗口。命令与外部工具引起的改动不在此预览内。

### 本机 WorkBuddy 和 Grok 助手

1. 在终端执行 `codebuddy` 按提示登录（[WorkBuddy Code CLI 入门](https://www.codebuddy.cn/docs/cli/quickstart)），另执行 `grok login`。分别执行 `command -v codebuddy` 和 `command -v grok` 找到可执行文件。WorkBuddy 走独立的 CodeBuddy CLI，不直接操控桌面应用。
2. 打开「设置 → 全局模型」点击对应命令行助手卡片，再点「打开数据目录」，在该目录的 `.env` 写入对应绝对路径，键名为 `DOGO_WORKBUDDY_CLI` 和 `DOGO_GROK_CLI`。只用其中一个时只配置对应变量。不要写密钥，更新 CLI 改变路径后要同步修改并重启 DogO。
3. 重启后在同一卡片点击「创建独立助手」。用户可以为每个 WorkBuddy 助手选择不同的模型，已有助手点「选择模型」即可修改。选择「WorkBuddy · 默认」会沿用 CodeBuddy 的默认设置。只想临时切换时，在聊天栏的「仅本次发送 · 主助手」里选模型。
4. 每次调用在临时目录启动进程，输入包含助手指令、选定对话文本。默认配置的两个助手关闭技能与共享记忆。无 DogO 工具调用、项目目录传递或桌面应用会话继承。外部 CLI 以本机用户身份运行，仍会使用自己的配置并可能向服务商发送内容、消耗额度。只配置可信程序。单次超时 120 秒。

本机桌面服务启动时读取一次 `codebuddy --help` 中的模型列表。列表读取失败或 CLI 未声明模型时仍保留默认选项。更新 CLI 后在全局模型的命令行助手卡片点「重新扫描模型」即可刷新列表，无需重启。`cli/workbuddy` 跟随默认模型，`cli/workbuddy/<模型 ID>` 在调用时传入 `--model <模型 ID>`。DogO 不预查账号权限或试调模型。指定模型被拒绝时会提示失败，可自行调整，DogO 不会自动换用其他模型。

如需委派给这两个助手，在主助手的「工具权限」中开启委派，打开「手动指定固定助手」并勾选目标。默认允许的协作成员不包含命令行助手。

如需让其他助手把某个外部操作当作工具调用，可用专用 MCP 服务限定调用范围，并在「设置 → MCP 服务」逐项授权。Skill 可以说明何时使用工具，注册新模型需要推理适配或 API 连接。

## MCP 服务

在「设置 → MCP 服务」为当前助手配置 stdio 或 Streamable HTTP 连接。发现工具后按名称授权。变更连接参数后需要重新授权。

- **stdio** 使用命令、参数及可选工作目录和环境变量。可以用 `python3` 启动 `crates/dogo-mcp/examples/mcp_demo.py`。
- **Streamable HTTP** 使用服务地址、可选 Bearer Token 或自定义请求头。运行 `python3 crates/dogo-mcp/examples/mcp_http_demo.py` 可在本机测试 `http://127.0.0.1:8765/mcp`。

## 独立运行一个助手

在仓库根目录运行以下示例。准备好 Rust 依赖后可以加 `--offline` 运行。

```sh
cargo run --locked -p dogo-agent --example two_tools
```

[示例](crates/dogo-agent/examples/two_tools.rs)使用一个按固定顺序发出请求的测试模型。第一次请求调用 `unit_price` 查到单价 15，第二次把单价交给 `subtotal` 计算 3 本的总价，第三次根据返回值回答“3 本笔记本共 45 元。”这是一个用户回合、三步推理、两次工具调用。无需配置密钥、项目或数据库。

只接一个模型和几项已授权的工具时，使用 [Agent](crates/dogo-agent/src/agent.rs)。需要连接 Chat Completions、Responses 或 oMLX 时，启用 `dogo-ai` 的 `http` 特性，参照[协议集成测试](apps/server/tests/agent_protocol.rs)创建 `HttpModel`。使用 `Agent::run_with_events` 可观察推理和工具执行，参见[事件与错误处理](docs/architecture.md#观察控制与工具结果)。实际 DogO 使用[宿主会话](crates/dogo-harness/src/runtime/turn/step/mod.rs)接入同一套循环，保留审批、撤权、恢复和独立复核。

## 在 DogO 宿主中提交一次运行

本地 Rust 调用方不需要启动桌面窗口。创建好现有 `RunService` 后，通过统一入口提交并取得运行句柄。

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
3. [通用循环](crates/dogo-agent/src/runtime.rs)请 [Session](crates/dogo-harness/src/runtime/turn/step/mod.rs) 准备输入，调用模型并校验响应。Session 判断整批操作是否允许，普通工具交给[执行分派](crates/dogo-harness/src/tools/dispatch.rs)。循环按调用 ID 回填结果并继续推理。
4. [worker](crates/dogo-harness/src/runtime/worker.rs) 在结束时核对取消状态，保存本轮新增记录。需要发布的候选文件由 [Publication](crates/dogo-harness/src/project/publication.rs) 在提交前复核权限。完成后才调度同一会话的下一条消息。

不同改动该落在哪一层、如何新增 Skill 和内置工具，见[开发分层](docs/architecture.md)。[分层测试](apps/server/tests/layers.rs) 随 `cargo test` 一起运行。

### 构建与发布

`./apps/desktop/package.sh` 将已构建应用打包，输出到 `target/packages`。本地包有 `-local` 后缀。应用菜单可检查更新，可选每日首次启动时自动检查。仅正式安装至 Applications 的 Developer ID 版本可自动安装匹配架构、团队签名、应用标识、系统评估和版本号的发行包，下次启动生效。

推送分支和提交 PR 不会自动运行 CI。需要验证或下载开发包时，在 [DogO 工作流](https://github.com/Hcshenziyang/DogO-Harness/actions/workflows/ci.yml) 页面选择 Run workflow。手动运行只验证和打包。

推送 `v*` 标签会触发验证。验证通过且标签与应用版本 `vX.Y.Z` 一致时，才会签名并发布。`release` 环境需要 `DOGO_CERTIFICATE_BASE64`、`DOGO_CERTIFICATE_PASSWORD`、`DOGO_SIGN_IDENTITY`、`DOGO_APPLE_ID`、`DOGO_TEAM_ID` 和 `DOGO_APP_PASSWORD`。本机可用 `DOGO_RELEASE=1`、`DOGO_SIGN_IDENTITY` 和已有的 `DOGO_NOTARY_PROFILE` 构建签名包。没有证书时不会发布本地包。

### 验证

```sh
zsh apps/desktop/tests/check-desktop.zsh
zsh apps/desktop/tests/installation.zsh
cargo test --locked -p dogoharness --no-default-features
```

测试使用临时数据库和模拟模型。可选的辅助功能测试需设置 `DOGO_NATIVE_AX=1`。
