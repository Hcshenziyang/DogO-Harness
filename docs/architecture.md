# DogO 开发分层

[文档目录](README.md) · [全局调度与任务调度讨论稿](规划/全局调度与任务调度.md)

接口说明见[会话触发与插件接口](规划/会话触发与插件接口.md)，涵盖会话投递、仅通知和完成回传。后续能力见 [Computer Use 与个人助理路线](规划/Computer-Use与个人助理路线.md)。下文描述当前实现。

## 经验同步插件

[同步插件](../plugins/knowledge-sync/server.rs) 通过 [KnowledgePort](../crates/dogo-plugin-api/src/lib.rs) 获得本机经验共享能力，依赖 Axum 处理私有桌面管道、reqwest 访问 HTTPS 网关。服务端在组装时只将这个接口交给该插件。同步插件没有对话查询或执行工具的接口。网络请求不持有主库锁。

- [宿主](../crates/dogo-storage/src/sqlite/supervisor/knowledge/sync.rs)在本机知识发布事务内登记共享范围，前台预演在保存点回滚。未设置 `share` 或 `local` 仅本机，`global` 供本人的设备复用，`project` 仅在有映射时发布。任务私有的来源不能扩散。待发队列只存引用和版本，发出前重新核对来源、授权、到期和项目别名。
- [中继](../services/knowledge-sync/README.md)按设备和随机条目标识区分来源。不同设备的独立判断可以并存。同一来源按版本更新，撤回只保留版本标记。每页变更在本地事务内更新游标和关键词索引。停止授权、修订为私有、合并或遗忘会在来源设备下一次成功同步时传播撤回。
- 接收项使用独立数字编号，只有当前任务允许经验复用且关键词命中才参与召回。来源标为 `shared`，具备相同的版本、采纳理由和本地效果统计。收到的原文只读，调度 Agent 可以另写自己的判断。人工提议无召回索引。插件不把 SQLite 或 Markdown 文件作为同步介质，用户可手动导出摘要。

## 工作区和依赖

[SwiftUI](../apps/desktop/Sources) 是唯一客户端。它启动 [dogoharness](../apps/server/src/main.rs) 并传入 `--stdio`。每个请求由[管道](../apps/server/src/api/pipe.rs)解码为进程内路由调用，使用 Axum 分发，不启动 HTTP API 监听器。模型请求、MCP 连接和账号登录仍可使用网络。

[管道调度](规划/桌面通信与请求调度优化.md)按请求编号分发响应，控制请求保留独立名额。等待模型时不占用读写循环。尚未取得推理名额时可以立即暂停。若等待期间用户补充了要求，未发出的旧请求失效。开启调度时，执行推理可让位给新的任务对话，已经发出的工具仍独立收尾。备份和恢复独占服务。数据库版本、分页协议和正文可见性见[SQLite 存储与搜索](规划/SQLite存储与会话搜索优化.md)。

| 包 | 负责什么 | 哪些决定留给调用方 |
| --- | --- | --- |
| [dogo-ai](../crates/dogo-ai/src/lib.rs) | 一次推理的输入、输出、正文增量、工具调用和用量。可选的 [HTTP 适配器](../crates/dogo-ai/src/http.rs) 支持 Chat Completions、Responses 和 oMLX | 连接、凭据、模型路由、并发和重试 |
| [dogo-agent](../crates/dogo-agent/src/runtime.rs) | 控制推理循环、发出生命周期事件、统一工具结果和错误格式、按调用 ID 配对历史 | 允许哪些工具、如何执行、是否需要审批、如何保存历史与验收结果 |
| [dogo-harness](../crates/dogo-harness/src/lib.rs) | 按会话排队，组织调度 Agent 与执行 Agent 的对话、分工、授权、交付和复盘 | 管道错误映射和启动参数在服务端 |
| [dogo-skills](../crates/dogo-skills/src/lib.rs) | 解析技能和版本依赖 | [宿主](../crates/dogo-harness/src/tools/skills/mod.rs)选择来源，检查技能授权 |
| [dogo-memory](../crates/dogo-memory/src/lib.rs) | 入口文本、补充笔记索引、按名称读取、按版本更新 | 助手可见范围由宿主设定，[文件与事务](../crates/dogo-storage/src/documents.rs)由存储实现 |
| [dogo-mcp](../crates/dogo-mcp/src/lib.rs) | 连接、发现、工具授权和调用，区分未发出、明确失败和结果未知 | [BindingStore](../crates/dogo-mcp/src/bindings.rs) 只接收持久化授权，凭据由宿主管理 |
| [dogo-storage](../crates/dogo-storage/src/lib.rs) | 保存记录与检查点，处理文件边界、事务和变更回滚 | [会话层](../crates/dogo-harness/src/session/mod.rs)按当前助手、模型和历史模式筛选上下文 |
| [dogo-plugin-api](../crates/dogo-plugin-api/src/lib.rs) | 提供插件描述、受限端口、压缩输入、路由结果及退出约定 | Server 绑定来源、管理后台任务和处理编译开关 |
| [apps/server](../apps/server/src/main.rs) | 组装数据库、模型和运行服务，处理桌面管道协议 | 装配压缩策略和两种计划任务触发器 |

### 长任务与窗口操作

- [进展检测](../crates/dogo-harness/src/runtime/turn/step/progress.rs)在完整工具批次后检查是否获得新结果。内容持续变化的读取可正常推进。无进展时通知调度者，持续空转则暂停并保留断点。
- [工具结果预览](../crates/dogo-harness/src/context/window.rs)在构造执行请求时自动收短可回读的长结果，保留工具配对、记录编号和原始断点。
- [执行追踪](../apps/desktop/Sources/Chat/RunHistory.swift)按单次运行最多加载最近 40 步，用步骤 ID 增量刷新或向前翻页。请求数和用量按本次运行汇总，续办的新一轮单独计量。
- [Computer Use](../crates/dogo-harness/src/tools/computer.rs) 由工具开关和主任务权限共同授权。每次组装工具清单、执行和领取操作时检查授权。后台只发步骤标识，桌面进程从本地管道领取参数，标准版由[桌面插件](../plugins/computer-use/README.md)管理 Cua Driver、悬浮预览和运行清理。精简版沿用[原生窗口操作](../apps/desktop/Sources/Core/ComputerSession.swift)。窗口引用只在本次运行内有效。

### 观察、控制与工具结果

[EventSink](../crates/dogo-agent/src/event.rs) 同步观察一次运行。执行推理和调度请求分别记录步骤。开启调度时，[执行循环](../crates/dogo-harness/src/runtime/turn/step/mod.rs)关闭执行者的公开正文通道，调度 Agent 确认交付后通过 `TextDelta` 发送答复。直接执行路径保留原有正文流。每次模型请求独立跟踪 `has_output()`，发出过正文就不会静默重试。工具开始、进度和结束由实际执行器发出，并发调用按 `call_id` 关联。取消时没有收到结果的调用不补造 `ToolFinished`，观察者可在 `AgentFinished` 清理未完成的记录。

[Runtime](../crates/dogo-agent/src/runtime.rs) 负责会影响运行的操作。`record_completion` 在解析前记用量，`finish_inference` 保存模型步骤状态，`checkpoint` 保存执行工具前的调用和继续推理前已配对的历史。这些回调失败都会中止运行。观察者不负责写入这些必要记录。

[ToolError 和 ToolOutput](../crates/dogo-agent/src/outcome.rs) 供嵌入式 Agent 和 DogO 共用。处理器通过 `ToolError::not_executed`、`failed` 或 `unknown` 返回可交给模型的错误，`ToolOutput::resolve` 按原调用 ID 生成结果。`ToolError::Fatal` 直接向宿主返回原始错误。必要的 SQLite 写入失败、调用 ID 重复、结果缺失都不能当作模型可修正的参数错误。

| 状态 | 示例 | 下一步模型收到的内容 |
| --- | --- | --- |
| `completed` | 文件读取成功 | 工具原文 |
| `not_executed` | 未注册、参数格式错误、拒绝审批 | `{"status":"not_executed","error":"…"}` |
| `failed` | 文件不存在、进程非零退出、MCP 明确失败 | `{"status":"failed","error":"…"}` |
| `unknown` | MCP 发出后断线 | `{"status":"unknown","error":"…"}` |

## Harness 核心目录

`dogo-harness` 当前按以下职责组织。目录调整不改变 `dogo_harness::runs` 的既有公开入口，它仍别名到 `runtime`。

```text
src/
├── agent/       DogO 执行设置、模型选择和能力授权
├── session/     会话加载、历史展示、补充指令和停止恢复
├── project/     项目与工作空间校验、普通文件变更追踪
├── runtime/     运行受理、队列、控制、Worker 和任务内调度
├── context/     按模型窗口组装输入、自动收短工具结果、回看已授权记录
├── tools/       工具路由、权限复核、审批、执行和审计
└── events/      Agent 生命周期输出与执行步骤审计关联
```

[会话状态](../crates/dogo-harness/src/runtime/status.rs)提供进度与修订号。[事件通知](../apps/server/src/api/events.rs)合并同一会话的变化，客户端按会话 ID 重新读取状态。

### macOS 源码位置

窗口与主题在 `App/`，数据模型、管道和共享状态在 `Core/`，消息与执行记录在 `Chat/`，检查器和后台进程在 `Inspector/`，设置在 `Settings/`，正文渲染在 `Markdown/`。

### 基础管理与本地数据

[项目、会话和本地数据管理](规划/项目与会话管理.md)覆盖标准版和精简版。历史提问的分支由 [session/branches](../crates/dogo-harness/src/session/branches.rs) 校验原文和位置，[存储层](../crates/dogo-storage/src/sqlite/regeneration.rs)在一次事务中写入新会话和公开正文。桌面端默认传入 branch=true，将同一组会话标记为可切换的分支。[对话树插件](../plugins/conversation-tree/BranchTree.swift) 通过 branch_parent_id、branch_position 和 branch_start 定位父会话、父提问和子会话独有后缀。各分支有独立的历史、审批和运行队列。after 保留选中回答，prune 归档原记录并将前缀支线挂回新主线，不回滚工作目录。branch-summary 仅向默认模型提供分叉后的公开文本，不调用工具，返回结果经审核后只追加到上级输入草稿。管理端按需通过 timeline=true 读取最近 100 个工具步骤的摘要，执行追踪保留完整记录，分支不复制源任务。新问题复用普通提交、审批和运行队列。会话迁移与项目删除共用 [rebind_chat](../crates/dogo-storage/src/sqlite/conversations.rs)。

桌面侧栏和完整对话树共用 [BranchLayout](../plugins/conversation-tree/BranchLayout.swift)。[Workspace](../apps/desktop/Sources/Core/Workspace.swift) 以会话列表为准，按 ID 补充运行摘要，每条会话只有一行。同一项目、同一分支组内才建立父子关系，缺失父节点时支线仍可单独打开。搜索、归档和无插件构建平铺会话。[共同历史](../plugins/conversation-tree/BranchTranscript.swift)按本会话的 branch_start 折叠，返回上级时按 branch_position 分页定位原提问。折叠只影响窗口显示，不改变模型上下文、历史记录或草稿。

打开执行追踪时按发起点击的会话读取记录，双栏并排时查看全部、重试和恢复也沿用该会话。历史分页在一个数据库读快照里读取每页的追踪摘要，逐条核对会话归属。切回会话时优先加载最新 30 轮，阅读位置更早时最多补读一页。若与最新页不连续，可从中间入口按页补齐。原记录被替换或删除时回到最新页。

本地备份和恢复仅经[桌面私有管道](../apps/server/src/api/pipe.rs)受理。恢复先停止受理并关闭插件和运行服务，再由[存储层](../crates/dogo-storage/src/sqlite/backup.rs)校验副本、保留原数据备份和替换数据。客户端暂停旧窗口写入，恢复成功后退出。

管理端请求 `timeline=true` 时，[会话历史](../crates/dogo-harness/src/session/history.rs)按原位置插入[失败记录](../crates/dogo-storage/src/sqlite/transcript.rs)和[暂停记录](../crates/dogo-storage/src/sqlite/tasks/continuation.rs)。同一位置可有多条，按受理顺序展示，不占用正式消息位置。重试或恢复沿用原运行 ID。公开进度与计时用于界面展示，模型专用推理字段留在原有隔离范围内。

### 主任务与运行

[任务存储](../crates/dogo-storage/src/sqlite/tasks.rs)将用户或调度 Agent 明确接续的运行放在同一主任务下。首轮运行 ID 同时用作任务 ID，每轮序号在任务中唯一，任务状态取最近一次运行的状态。队列、历史和执行追踪读取同一份任务快照。验收、权限、策略版本和决策数量以不含个人策略正文的回执保存。

| 用户动作 | 服务端语义 |
| --- | --- |
| 直接发送、排队或自动触发 | 先独立受理。普通发言可由调度 Agent 在首轮对话选择续办。带新验收条件（`acceptance`，最多 1000 字）或自动触发时另起任务 |
| 执行中讨论 | 绑定原运行独立收发。调度 Agent 可答复、独立分派、定向联系或调整执行者、预约复查 |
| 直接调整本轮执行 | 原运行追加明确要求，旧执行候选失效 |
| 点击暂停记录上的恢复按钮 | 按原上下文恢复原运行，结果追加至当前会话末尾，保留其间消息。恢复请求可带 `permission_mode`，由宿主复核来源、授权和调度限制。自动任务不能扩大权限，未执行的操作可能需要重新审批 |
| 明确继续 | `task_id` 和 `previous_run` 同时提交。只接受同会话最新、未分离、无未知工具结果的成功普通交付。可用 `correction: true` 明确指明纠正 |
| 新分支、重新生成、剪枝 | 新会话独立受理，保留选定目录、模型和受限权限，临时完全放行不跨分支传递 |

手动继续先按原始请求去重，再核对资格，任务关联和运行在同一事务写入。提交与执行准备时均核对模型、连接与工作目录。累计目标、历次补充和换行按 UTF-8 计，超过 48 KiB 时返回本次剩余字节数，可缩短补充后重新提交或新建任务。

调度 Agent 通过 [`continue_task`](../crates/dogo-storage/src/sqlite/tasks/continuation.rs) 将本次发言关联到一个候选 `run_id`。宿主在事务内复核范围、最新轮次、目标长度与权限。新运行只继承用户目标、补充和验收条件，权限取新旧上限中更严者，保留调度限权。同范围且获准读取的历史可供参考，旧断点不重放，执行与验收重新记录。操作结果未知或已有后续轮次时，禁止再次续办或[恢复原运行](../crates/dogo-storage/src/sqlite/recovery.rs)。

桌面管道断开时，服务在同一把队列锁下关闭受理和派发，通知活动任务停止。排队项移出队列并记录为中断，重启后由用户决定是否恢复。详见[关闭与并发回归](../apps/server/tests/pipe_concurrency.py)。

审批来源与临时执行步骤关联。用户降低会话权限时，服务在同一把队列锁下批量保存当前运行和已排队任务的新上限，再更新执行信号。自动计划可固定工作目录和模型，执行时重新检查有效性。详见[跨轮回归](../apps/server/tests/task_lifecycle.py)和[自动计划回归](../apps/server/tests/automation.py)。

### Harness 调度

同一会话的主任务仍串行执行。任务进行期间，同一轮内可以同时推进执行和调度对话。每个主任务可以有多轮运行，每轮由一个调度 Agent 面向用户，按需安排零到多个执行 Agent。分工共用本轮运行 ID 和一个授权身份。[跨任务协调与同窗多任务并发](规划/全局调度与任务调度.md)仍在讨论。

[step::run](../crates/dogo-harness/src/runtime/turn/step/mod.rs) 调用 [Supervisor::load](../crates/dogo-harness/src/runtime/turn/supervisor/mod.rs)。新任务读取[个人策略](../crates/dogo-storage/src/sqlite/supervisor/policy.rs)，手动继续继承原策略和限权，恢复读取本轮快照。新任务关闭调度、没有独立策略目录或使用外部 CLI 时，直接调用 `execute_assignment`。已由调度 Agent 接管的运行缺少快照时，不能降级为直接执行。

[调度模型](../apps/desktop/Sources/Settings/GeneralSettings.swift)由用户在「设置 → 调度 Agent」中选择。开启调度后，普通会话只可为同一模型调整思考强度。[受理](../crates/dogo-harness/src/runtime/submit.rs)和[执行准备](../crates/dogo-harness/src/runtime/worker.rs)分别核对会话选项与实际运行策略。关闭调度后，会话可另选直答模型。明确绑定模型的自动计划仍使用所绑定的模型。

#### 调度 Agent 的任务上下文

任务对话与过程检查共用 [`task_context`](../crates/dogo-harness/src/runtime/turn/supervisor/context.rs)。每次请求从当前任务取得用户目标、已生效的补充和验收条件，另用 `history` 记录调度 Agent 的分工、判断、执行简报、异常和核验。分工中的限制来自调度 Agent，不能据此声称用户要求暂停或扩大权限。

[事件读取](../crates/dogo-storage/src/sqlite/supervisor.rs)按游标增量读取既有 `supervisor_events`。恢复时可从库中重建。只读取同一主任务、同一会话截至当前轮的记录，排除已脱离会话的运行。跨轮还要求 `scope` 非空且相同。长任务保留近期事件，并从较早记录中分别保留最近的分派、普通简报、阻塞简报、暂停决定和核验。记录按轮次、用户指令版本和执行代次区分。旧事实可帮助恢复，不能代替当前验收证据。

同一用户指令下的只读补查可以综合此前的提交。仅在有新提交、执行权限仍为只读、没有未知结果且调度模型一致时，任务对话才从当前断点取回较早的只读结论作为 `earlier_findings`。最多保留三条、合计 3200 字。改口和写入前的旧结论不进入这里，也不会把执行草稿或其他执行者的记录交给新执行者。交付断点只认当前代次。

#### 执行期间的调度对话

[会话内收件](../crates/dogo-harness/src/session/steering.rs)从完成调度初始化开始接受原运行的 `POST conversations/{id}/turns/{run}/discuss`。文本上限 16 KiB，同一轮最多受理 64 条、合计 64 KiB，最多 8 条尚无独立分工的待答消息。与直接引导的请求 ID 互斥，重试可查询原回执。调度关闭或外部 CLI 沿用直接引导。讨论请求独立记为 `supervisor_discussion`，在进度和带时间线的历史提问上返回 `discussions`。

[调度循环](../crates/dogo-harness/src/runtime/turn/supervisor/discussion/dispatcher.rs)和原任务同生共停。调度 Agent 读取任务上下文、授权范围内的公开问答、当前分工、执行简报和工具状态摘要，自行决定如何处理发言。宿主不按业务词汇分类。讨论和各执行者共用模型并发限制。讨论请求可以直接排队，不抢占已经开始的请求。主线完成后，仍有未答发言或活动分工时，整轮暂不交付。

- `respond_to_discussion` 只答复本条发言，无需改动任何分工。可用 `revisit_after` 预约 1–1024 个主执行工具批次后复查。
- `spawn_agent`、`assign_agent`、`execute_agent`、`review_agent` 和 `parallel_agents` 可以异步安排独立工作。结果按运行、讨论和执行者编号回传。等待结果期间可以调度下一条发言，答复顺序可与提问顺序不同。每轮最多同时保留 8 个运行或暂停的独立执行者，累计最多 32 个。调度 Agent 决定是否再次派发、改派或直接答复。失败次数不改变工具目录。
- `list_agents` 列出执行者。发消息、查进度、改分工、调模型、暂停、恢复和停止都指向具体执行者。`main` 仅代表当前主执行分工。普通补充在下一次请求前传达。明确修改主执行目标时，调整与答复在同一事务提交，旧推理失效，已开始的工具先保存回执。
- [独立执行者](../crates/dogo-harness/src/runtime/turn/supervisor/lane.rs)只接收自身分工和补充，使用独立的工具记录。默认只读。授权的副本修改只进入所选工作区。提交到共享目录前重新核对权限、读依赖和目标版本。讨论中的独立分工可在具名可写副本显式分配前台命令。沿用工作区信任和工具策略，需审批时只允许单次放行。每次从授权文件和该分工的暂存内容构建一次性沙箱，禁用网络、宿主访问和后台服务，丢弃命令产生的变更。桌面和 MCP 不在该分工目录中。合并使旧交付和验收失效。只读报告不会改写主线进度。暂停整轮或进程退出后，恢复时保留已知结果并标明中断，不重放已开始的独立操作。
- `groups` 从当前权限目录选择工具和技能，`report_instructions` 指定[汇报要求](../crates/dogo-harness/src/runtime/turn/supervisor/lane/delivery.rs)。执行者可提交正文或结构化结果。结论、可选清单、声明的证据编号和宿主实际记录的工具批次分开返回，缺失引用另列。长字段可用 [read_agent_report](../crates/dogo-harness/src/runtime/turn/supervisor/discussion/reports.rs) 在同一讨论中按字符偏移查看。部分完成和受阻可保留结论，均不发布暂存。
- [报告校验](../crates/dogo-harness/src/runtime/turn/supervisor/report.rs)允许引用路径、行号、符号和搜索语句。普通文字与历史、指令或工具记录相同不会触发拦截。仍校验格式、大小、凭据、敏感数据和编码附件。使用 `web_search` 后，链接须与配对的检索结果完整匹配，禁止照搬完整网页摘录。校验失败只反馈原因和修改提示，不回显敏感片段。

[工作区管理](../crates/dogo-harness/src/runtime/turn/supervisor/workspaces.rs)随 `TurnRunner` 创建，主对话和运行中讨论共用一份登记表。逻辑编号指向当前运行持有的私有目录，工具授权仍使用项目的原始身份。每个执行者持有独立的读取与写入日志，目录使用期间不能刷新或释放。共享只读分工会把曾读文件和检索的变化摘要随简报返回，由调度 Agent 自主判断结果是否仍可用。写入仍受版本校验约束。

[来源](../crates/dogo-harness/src/tools/workspace_source.rs)可按范围复核当前文本，也可以从本地 Git 分支或提交直接读取树和对象。Git 版本副本不登记到用户仓库，不触发检出或远端抓取。管理操作单独记录为 `supervisor_workspace`，发布到共享目录另记 `supervisor_merge`。只暂存不会作废主线验收。旧编号在暂停后恢复时失效，不能用历史简报重建或重放变更。见[工作区管理](规划/Harness调度能力.md#工作区管理)。

`task_context.board` 是调度 Agent 自定结构的任务记录。分派、过程判断或讨论可以附带 `board` 整体更新，`organize_task` 可独立整理或一并交付。对象最多 16 KiB，空对象清空。宿主不解释业务分类，不把任务记录当作权限、工具或完成凭据。任务记录的继承和公开问答的范围见[升级与恢复](规划/SQLite存储与会话搜索优化.md#任务对话与执行记录)。

#### 任务对话

[Supervisor::coordinate](../crates/dogo-harness/src/runtime/turn/supervisor/dialogue.rs) 以 `DOGO_TASK_COORDINATOR` 发起任务对话，执行追踪中记为 `supervisor_dialogue`。模型直接输出助手正文，或发出一个原生调度工具调用。Responses 和 Chat Completions 共用[调度工具的声明与解码](../crates/dogo-harness/src/runtime/turn/supervisor/dialogue/tools.rs)。输入含允许读取的公开问答、当前目标与补充、验收条件、可用能力、权限和资源。历史只保留最近的完整轮次，正文先按 32 KiB 筛选，再按模型余量收短。模型和上下文余量允许时，下一次对话还会带上最近一次调度调用及其配对回执。业务工具由执行 Agent 调用。

宿主先验证工具名、调用编号及参数。合法工具的参数有误时，宿主以原调用编号返回错误回执，允许模型修正一次，两次请求各自计量。初次分派遇到未知工具会拒绝执行，并允许一次不带原参数的纠正。工具名与参数错误共用一次纠错机会。无效调用编号或相互冲突的分派会被拒绝。助手正文即使是含 `action` 字段的 JSON 示例，也按原文交付。[原生调用、纠错与自然语言交付回归](../apps/server/tests/coordinator.py)

| 阶段 | 触发条件与后续动作 |
| --- | --- |
| `start` | 管理端允许读取历史时，普通发言首轮通过 `continuable_tasks` 提供同会话内符合授权的暂停项和最近成功项。调度 Agent 可直接答复、澄清、另行分派、用 `continue_task` 接续其中一项，或用 `pause_task` 等待用户处理。宿主不按关键词续办 |
| `delivery` | `execute_agent` 经主执行循环提交成果，调度 Agent 读取 `result`，决定回复或重新分派 |
| `report` | `assign_agent`、`review_agent` 或 `parallel_agents` 返回简报。单独调用 `adjust_resources` 调整执行资源或收紧权限后，也在此阶段重新判断 |
| `knowledge` | 授权允许时，`manage_knowledge` 可补查知识、暂存变更、选择复盘方式或记录直答采纳的条目。随后回到任务对话，不启动执行分工。使用 `remember_and_reply` 则一次提交变更和最终答复，进入交付 |
| `steer` | 用户补充已生效，旧的未提交决定作废。调度 Agent 按最新要求决定答复、更新分工或暂停 |
| `resume` | 恢复原运行，核对断点和操作状态。只有宿主写入的 `dogo_submission` 同时匹配当前用户指令版本和执行代次，才回到 `delivery` 补做交付 |

用户改口会更新指令版本。初稿完成后再次执行或安排可写分工，宿主在派单前持久化新代次。支线即使写入成功后汇报失败，恢复时也要重新核对操作。只读复核保留原稿。任务对话、运行中讨论、过程检查和前台经验记录使用本轮调度模型，调度工具不能自行更换它。任务对话使用传输层的首包与空闲超时，内部过程检查仍有 60 秒总时限。见[恢复与交付测试](../apps/server/tests/coordinator_recovery.py)。

调度 Agent 提交完整正文后，Worker 将用户输入、补充和公开答复写入会话。执行草稿和工具交换保存在独立的[执行轨迹](../crates/dogo-storage/src/sqlite/supervisor/trace.rs)中。执行 Agent 默认只看本次分工，任务约束由 Harness 直接提供。已有成果被退回重做时，宿主重建执行上下文、清除旧验收和文件读取记录，修改文件前需要重新读取。详见[任务对话回归](../apps/server/tests/coordinator.py)。

任务快照分别提供执行、验收和交付结果。主执行者提交当前有效成果时，`execution_status` 为 `completed`。公开答复写入会话后，`delivery_status` 才为 `delivered`，纯直答也可以达到此状态。有效成果等待交付时为 `pending`，此时运行失败或中断则为 `failed`。恢复还需核对任务范围、消息位置和未知操作。`delivery_retryable` 成立时，客户端可继续或重试这次交付。验收单独读取 `verification`。[状态查询](../crates/dogo-storage/src/sqlite/tasks.rs) · [桌面展示](../apps/desktop/Sources/Core/Models.swift)

#### 执行过程检查

主执行循环可在安全边界发起 `DOGO_SUPERVISOR_DECISION`，记为 `supervisor_decision`。[过程检查](../crates/dogo-harness/src/runtime/turn/supervisor/inference.rs)读取策略和 `Wake`，包括任务上下文、当前分工、工具名与状态、简报、材料索引、权限、核验、用量和可用经验。宿主不附加执行对话、工具参数、回执原文或候选答复。这次无工具请求返回内部 JSON 决策。`accept` 结束检查，最终答复仍由任务对话提交。

| 运行信号 | 行为 |
| --- | --- |
| 普通首批工具完成 | `execute_agent.supervision` 默认 `simple`。成功读写且无其他触发条件时继续执行。已发生的变更仍须在交付前核验。选 `supervised` 或设置 `first_tools: true` 时检查首批工具，可预约批次、时间或事件 |
| 到达预约条件、遇到异常或执行者提交简报 | 批次边界合并检查。时间预约也在此检查，审批等待不计时，不能据此唤醒已暂停的任务 |
| 执行模型短暂重试后仍不可用 | 有其他执行模型可选时，固定调度模型收到 `model_unavailable` 信号和资源信息。请求不附带任务背景、分工或简报。只有显式改派才会继续执行 |
| 预计超过可用窗口或服务端明确拒绝输入 | 无需等到预约时间，立即通知调度者调整资源 |
| 执行者准备提交成果 | `supervised` 在用过工具后检查收尾。也可单独设置 `finish: true` 或 `verify: true`。显式验收、实际变更、未知结果和故障等信号按运行事实触发相应检查，被退回的草稿保留在执行侧 |

[资源选择](../crates/dogo-harness/src/runtime/turn/resources.rs)允许调度 Agent 跨连接为主执行者选择 `resources.model`。候选来自已启用的 `resources.choices`，有附图或待处理截图时限制到原图像授权模型。跨连接改派时按本轮目标重新安排执行，不把原工作记录、工具回执或原始交接材料转交给新模型。调度模型保持不变。运行中讨论通过 `resources.main_choices` 展示主线范围。

独立执行、复核和并行分工可从 `resources.independent_choices` 跨连接选择已配置且启用的模型，运行中讨论在 `resources.choices` 提供该目录。以完整模型 ID 区分同名模型。明确固定模型的自动计划沿用其绑定。每项的 `model` 和 `effort` 只对该分工生效。分工内容、执行规则及该分工获准的工具结果会交给所选模型，其他模型不自动接收主线附图，跨来源不重放主线原始交接材料。运行中改派清除旧模型工具回执与未发布暂存。派发前和取得请求名额后均校验实时目录及思考强度。各请求独立申请和释放模型名额，调度 Agent 等待执行时不占用名额。`available_slots` 表示当前执行模型在全局与来源限制下的可用名额。

桌面管道通过 `GET /api/model-concurrency` 读取全局和每个来源的上限。`PUT` 只提交修改过的 `global` 或 `sources`，后者使用 `model-sources` 的来源 ID。配置文件写入成功后重新检查等待队列，调小上限时不打断已有推理。`GET /api/tasks/priorities` 只返回已设置的项目优先级，`PUT /api/tasks` 更新项目优先级。来源隔离、动态调整和重启验证见[进程测试](../apps/server/tests/model_concurrency.py)。

权限分为用户主任务上限、调度限制和工具授权。调度者可在用户许可内缩小各条执行线的能力集合。显式选择 `mode: read_only` 并要求加入 `run_command` 会返回参数错误。简化过程检查只影响调度频率，命令仍须经过原有的工具授权与审批。

在 `simple` 下，宿主可识别[固定查询和 Git 分支占用回执](../crates/dogo-harness/src/runtime/turn/supervisor/report.rs)。没有先前变更、待复查故障或未知结果时，单次切换因其他工作树占用而明确被拒，执行 Agent 可直接反馈。紧随其后的首次只读核对即使返回相同状态，也不会仅因此被判为空转。切换仍记录为失败。其他错误、回执截断、重复尝试或实际写入仍按原规则检查。

| 过程检查动作 | 宿主执行方式 |
| --- | --- |
| `continue` / `ask` | 放行继续，或请求执行者汇报进度和证据 |
| `accept` | 允许执行者提交成果，保留已有核验状态，不能把未验证改为通过 |
| `limit` / `restore` | 调整或撤销主任务调度限制。限制与原因随断点和明确续办保留，解除后遵循用户当前上限 |
| `assign` | 根据 `mode` 和 `batches` 分配临时上下文和工具批数，完成或受阻时可提前汇报 |
| `review` | 调度者指定核查批数，临时上下文可读取获准的用户附图，使用获准的文件读取与搜索工具，不加载 Skill，不继承主执行的历史和截图 |
| `replace` / `redirect` | 在主线换用新上下文或更新引导。可按编号指定材料，交接前核对来源。接手后 `redirect` 省略 `materials` 保留选择，传 `[]` 撤回。换人后需重新读取文件才能改写 |
| `verify` | 用当前执行侧的证据做阶段核验。只回传状态与批次，独立于最终验收 |
| `parallel` | 校验分工、依赖与每项授权，按层隔离并发，合并前检查版本和冲突，结束后回主线复验 |
| `pause` / `stop` | 在安全边界暂停或终止当前任务。已执行的操作不会被撤回 |

[计划校验](../crates/dogo-harness/src/runtime/turn/supervisor/plan.rs)在更新资源和状态前检查完整分组和材料索引。原文由[交接模块](../crates/dogo-harness/src/runtime/turn/supervisor/handoff.rs)只在执行侧取出。工具与 Skill 分组应用于提示、枚举和调用路由，执行时重新核对实时授权。用户降权优先于已经生成的决定。

临时执行共享全局及来源模型并发名额、实时用户上限、审批与取消信号，文件读取记录独立。普通分工使用当前工作区。[并行分工](../crates/dogo-harness/src/runtime/turn/supervisor/parallel.rs)按授权读取并在[隔离副本](../crates/dogo-harness/src/tools/isolated.rs)暂存，空闲名额按完成顺序补位，只有明确授权合并的分工才向目标写回。并行写入限每个文本文件 64 KiB，只读支线可分段读取 2 MiB 内的文本。合并前核对已读文件和检索结果对同层写入的依赖。同一文件通过不同拼写访问时，根据已有文件的设备号和文件号识别冲突，未创建的文件在 macOS 上遵循父目录所在卷的大小写规则。识别结果只用于阻止冲突，不能用来扩大读写授权。合并步骤单独记账，冲突不覆盖。整组结束后以 `supervisor_parallel_result` 记录各分工状态，即使没有可发布项也能核对结果。临时执行不能再创建执行上下文、使用桌面或启动后台服务。收到临时执行报告、应询汇报或阶段核验后，调度者可继续核查或回到主线。主执行只接收经过校验的报告。详见[权限联调](../apps/server/tests/supervisor_permissions.py)。

持续失败或重复读取时，Harness 在第 1、2、4、8 等批次合并通知，调度者可预约更早查看。主执行循环有进展时不按工具总批数截断。连续无进展达到 12 批，或关闭调度后达到 6 批，会暂停。连续 12 个没有主执行进展的控制决定也会触发保护。任务对话另设连续分派上限，达到 12 次后暂停，用户补充会重置该计数。暂停前保留断点。

[执行侧核验](../crates/dogo-harness/src/runtime/turn/supervisor/report.rs)只使用最近一次变更后的有限证据。暂存最多 8 条回执，每条最多 1600 字。没有可核对的证据、存在未知结果、引用不存在的批号或核验响应无效时标记未验证。结束判断收到状态和证据批号，不读取候选答案。暂停恢复不复用内存中的原始回执。

#### 复盘与经验

[指令与调度](../apps/desktop/Sources/Settings/SupervisionSettings.swift)通过[管理接口](../apps/server/src/api/mod.rs) `GET /api/supervisor/policy` 读取调度开关、版本和警告。设置调度开关时，`PUT` 只接受当前 `version` 和布尔值 `enabled`，不传策略正文。存储层校验磁盘文件和版本，保留手写规则。文件无效或已被其他窗口修改时拒绝覆盖。新建规则默认允许空闲复盘。升级不重写原有文档，保留策略版本、关联经验和旧版明确停用复盘的选择。

[空闲复盘](../crates/dogo-harness/src/runtime/turn/supervisor/reflection.rs)仅处理已成功或失败且获准学习的调度任务。默认 `learning=auto` 在已有调度决策或工具调用且未成功发布前台知识时复盘，普通直答默认跳过。调度 Agent 可选 `review` 追加复盘或 `skip` 跳过，用户补充后重置为自动。队列最多保留 16 项，空闲两秒后再取。前台工作可抢占，复盘请求无工具。

分段摘要、最终复盘和策略实验使用该任务的调度模型。入队、领取请求名额和写回时核对原模型、连接与工作目录指纹及当前授权，拒绝向其他模型转发。切换默认调度模型会[撤销旧模型的待处理和在途复盘](../crates/dogo-harness/src/runtime/control.rs)，明确绑定模型的自动计划除外。撤销不能收回已发出的请求。

[任务轨迹](../crates/dogo-storage/src/sqlite/supervisor/trace.rs)按任务、轮次及历史权限读取。「仅本轮」限制在当前运行，「仅对话正文」还可带入同任务早期问答，「对话和工具记录」允许附加同范围的早期执行记录。单页直接交给 `DOGO_SUPERVISOR_REFLECTION`。多页用 `DOGO_TASK_REVIEW_PAGE` 逐页传递累计摘要，再汇总复盘。脱敏材料按页放在本次临时 SQLite 库中。远程模型可能收到文件内容和已检索的知识。每页与最终复盘分别计量，前台调用统计排除后台复盘与实验。

**前台记录**　允许学习时，调度 Agent 可将 `changes` 随分派或运行中判断一起提交，也可以单独调用 `manage_knowledge`。已有充分依据且准备答复时，`remember_and_reply` 同时提交 `changes` 和 `answer`。每批最多四项操作。模型选择 `learning=skip` 只会跳过后台复盘。普通纯文本答复不会被解析成写入请求。

[暂存与发布](../crates/dogo-storage/src/sqlite/supervisor/knowledge/pending.rs)按运行、用户指令版本和知识版本隔离。当前运行可以预览暂存结果，其他任务仍读已提交版本。[保存公开答复](../crates/dogo-storage/src/sqlite/conversations.rs)时，宿主在同一事务内复核当前权限、期限和依赖版本后发布。未被受理的变更不会随交付生效。暂存后改口、取消、失败或出现版本冲突时不发布这批变更。调度事件里的 `memory_write_count` 表示已受理的变更数，`memory_write_rejected` 表示暂存受阻。判断是否已对下一任务生效，还需检查发布状态和实际写入的版本。

**分类和期限**　[学习计划](../crates/dogo-harness/src/runtime/turn/supervisor/reflection/learning.rs)允许模型不记录，或选择新增、更新、合并、遗忘和提出人工建议。调度 Agent 自定 `kind`（1 至 64 字）、主题、标签、正文与关联。分类名称不决定期限或权限。创建时 `ttl_seconds` 为正整数表示保留秒数，前台从暂存时刻起算，`0` 表示无固定到期时间。更新或合并时可改类别、重设期限，省略期限沿用目标条目的原到期时刻。`task_only=true` 只允许同一主任务使用，跨轮续办还须仍在原授权范围内。不能通过更新、关联或合并把任务专用知识扩散给其他任务。详见[存储与授权](规划/SQLite存储与会话搜索优化.md#调度知识与授权)。

**后台整理**　空闲复盘可参考本轮已经采纳和写入的知识，独立决定是否补充或修订。在线和复盘写入共用来源、版本和原文保护检查。知识以声明式文字作为参考，不注册新工具，也不改工作区的 `SKILL.md`。本地候选 Markdown 和旧版预设标签可独立保存，知识生效无须修改 `POLICY.md`。

**召回与采纳**　只有获准学习并选择「对话和工具记录」时，任务对话和过程检查才会取得同一授权范围的 [`knowledge`](../crates/dogo-harness/src/runtime/turn/supervisor/knowledge.rs)。宿主按原目标和已生效的补充在本地检索，调度 Agent 也可通过 `manage_knowledge.query` 主动补查。执行 Agent 不直接接收知识库，调度 Agent 将适用的约束写入本轮分工。知识不覆盖用户指示、当前授权或验收证据。执行模型不可用时的资源重分配请求不读取这些条目。

**本机经验库**　「设置 → 调度 Agent → [经验库](../apps/desktop/Sources/Settings/ExperienceLibrary.swift)」通过[管理接口](../apps/server/src/api/knowledge.rs) `GET /api/supervisor/knowledge` 查询当前身份已发布且仍有权查看的本地条目。支持按范围、来源、关键词筛选，按时间或当前版本的召回、采纳次数排序，每页 20 条。通过 `PUT` 或 `DELETE /api/supervisor/knowledge/{id}` 修订、删除时，[存储层](../crates/dogo-storage/src/sqlite/supervisor/knowledge/library.rs)在事务内复核来源运行和条目版本。人工修订限主题和正文，保留原有适用范围与期限。待发布条目、其他设备的只读副本及人工改进提议由各自入口管理。

**效果统计**　`supervisor_events` 记录已提供的编号和版本。采纳时，调度 Agent 另给 `applied_knowledge` 和 `knowledge_reason`，只能选本次提供的至多四个不同编号，并说明改变了什么。[效果统计](../crates/dogo-storage/src/sqlite/supervisor/knowledge/recall.rs)按实际采纳的版本汇总运行数、失败、验收通过与用户明确纠正，同一运行重复采纳同版只计一次。复盘可据此修订经验。判断是否真正改变行为还要对照分派和工具记录。[近 30 天同类信号的动作统计及枚举提示](../crates/dogo-storage/src/sqlite/supervisor/lessons.rs)另行提供。

**人工处理范围**　`new_tool`、`builtin_tool`、`harness_core` 分别表示新增工具、改造内置工具和修改 Harness 核心。这三个保留标识只接受 `propose`，写入独立提议表，没有执行、测试、迭代或发布工具的入口，也不参与知识召回。调度 Agent 不得委托执行者或借用 Skill、流程实施这些变更。桌面端展开「调度经验与改进提议」时向管理端请求 [`GET /api/conversations/{chat}/runs/{run}/learning`](../crates/dogo-storage/src/sqlite/supervisor/learning_log.rs)，查看本轮变更、发布状态、人工提议与调度记录。采纳内容按编号和当时版本核对来源，授权仍有效、未到期且未遗忘时才展示正文。

[执行追踪中的改进建议](../apps/desktop/Sources/Settings/ProposalSettings.swift)通过[管理接口](../apps/server/src/api/proposals.rs) `GET /api/supervisor/proposals` 分页查询。按类型和关键词确定各状态的数量，再按状态筛选列表。修改时 `PUT /api/supervisor/proposals/{id}` 只接收来源运行编号和评估状态。[本地存储](../crates/dogo-storage/src/sqlite/supervisor/proposals.rs)在读写时核对来源权限。人工标记与模型提交的正文分表保存，不触发调度。

见[授权与存储回归](../crates/dogo-storage/src/sqlite/supervisor/knowledge/tests.rs)、[复盘抢占与原文校验](../apps/server/tests/coordinator_reflection.py)、[连续任务学习对照](规划/Harness调度能力.md#连续任务学习对照)和[跨任务实测](规划/Harness调度能力.md#跨任务学习对照)。

[策略实验](../crates/dogo-harness/src/runtime/turn/supervisor/reflection/experiment.rs)只接受项目外个人目录中的显式请求。领取、归档和初始报告使用同一批文件变更。每次模型请求完成计量后，按前一版内容核对并更新报告，外部修改时停止写入。实验不执行调度动作，也不更改个人策略。

[经验对比](../crates/dogo-storage/src/sqlite/supervisor/experience.rs)从本轮之前的最近 256 条事件中，按原因、末次工具及其状态、关键性和失败或重复深度匹配。每个主任务在同一条件和版本下只计一次，排除当前任务及未结束样本。按动作、工具与 Skill 组合、模型切换、思考强度调整、历史整理方式和版本比较未干预、补验通过、失败、未验证、额外调用和后续用户纠正。观察窗口到下一次调度判断为止，最终验收与纠正另计。只返回汇总数字。观察数据可能有选择偏差，不能说明因果关系。

[隔离联调](../apps/server/tests/supervisor_flow.py)覆盖单槽下的分派、改口、恢复、分段计量、抢占、建议复用和备份隔离。更多分工限制与验收入口见[调度能力与验收](规划/Harness调度能力.md)。

### 会话触发与完成回传

[服务宿主](../apps/server/src/plugins/automation.rs)收到桌面权限快照后处理到期计划和未确认回传。「每天首次打开 DogO」使用首个窗口的本地日期，仍由 `greeting` 插件处理。插件只取得限定来源和项目的 [SessionPort](../crates/dogo-harness/src/runtime/delivery.rs)。[存储层](../crates/dogo-storage/src/sqlite/deliveries.rs)在同一事务内登记投递、可选新会话、运行和回传约定。提交后 Harness 发布队列变化。通知不进入普通消息历史，默认不参与推理。

### 上下文压缩插件

[压缩](../plugins/compression/Cargo.toml)、[每日首次打开](../plugins/greeting/Cargo.toml)和[定时调度](../plugins/scheduler/Cargo.toml)分别是可独立测试的 Cargo 包，以 `SPEC` 作为注册入口。插件依赖 [dogo-plugin-api](../crates/dogo-plugin-api/src/lib.rs) 显式导出的协议，无法直接导入 Server 的状态或私有路由。需要后台任务的插件通过 `PluginContext` 获取带来源的会话端口、停机令牌并登记任务。压缩仅取得权限过滤后的 `CompressionInput`。最小构建保留工作区清单，按 Cargo 特性裁掉具体插件依赖。Swift 独有的插件仍由桌面构建脚本装配。

[服务装配](../apps/server/src/plugins/mod.rs)通过 [RunOptions](../crates/dogo-harness/src/runtime/mod.rs) 注入工厂。每个回合创建独立策略，Harness 不导入插件源码。插件和宿主在同一进程内，只加载受信任的编译期代码。

1. [历史过滤](../crates/dogo-harness/src/context/mod.rs)先排除未授权历史。[工具结果预览](../crates/dogo-harness/src/context/window.rs)自动将大于 8 KiB 的可回读结果收短至约 4 KiB，保留首尾和回读位置。短输出、写入、错误、未知状态和回读结果不受影响。每次从原文生成预览。
2. [请求准备](../crates/dogo-harness/src/runtime/turn/step/inference.rs)按预览后的实际内容估算容量，再判断唤醒。`keep` 保留所有轮次，`tools` 按目标进一步收短回执，`summary` 整理早期记录并保留指定数量的近期轮次与当前问题。关掉插件仍有自动预览、回看和窗口保护，插件仅提供[历史摘录](../plugins/compression/summary.rs)。
3. [单轮整理](../crates/dogo-harness/src/context/batches.rs)仅在摘要模式下预览后仍超过目标且允许回读时生效。从较早的完整调用批次开始，用状态和原始回执编号替代已识别的成功调用及其配套推理。保留最近完整批次、用户补充、助手正文、未完成或异常批次，以及不能安全概括的工具结果。原文和断点保持不变。
4. [容量观测](../crates/dogo-harness/src/context/budget.rs)为输出预留空间。模型报告的 `input_tokens` 或 `prompt_tokens` 包含已缓存输入，按同一执行上下文和模型校准。请求增加时仅估算净增内容，缩减时按剩余比例换算。无实测时用每 3 字节约 1 token 的估算。推理项的 `encrypted_content` 只计入传输字节数。遇到 `context_pressure` 或 `context_overflow` 时，调度者可要求缩小输入或暂停。调度不可用或缩减不足时，宿主尝试一次保护性整理并记录 `context_fallback`。明确拒窗且尚无流式正文时才可用更小输入重试一次。原始历史、工具执行和审批不会重放。
5. [长任务测试](../apps/server/tests/context_calibration.py)覆盖加密推理回放、真实输入用量校准、单轮多批整理、原始断点与回读。[单槽隔离测试](../apps/server/tests/autonomous_resources.py)验证主动整理、拒窗处理、强度变化、工具回看、关闭调度、普通错误和重复拒窗。

旧版工作流、已归档插件及 Web 端位于 `archive/plugins-web-c4cbbbb`。历史数据的变更和备份范围见[数据库升级与恢复](规划/SQLite存储与会话搜索优化.md#升级与恢复)。

### 普通 Agent 对话执行路径

1. 传输层把消息交给 [submit](../crates/dogo-harness/src/runtime/submit.rs)，完成参数、助手、工作目录和重复请求检查。
2. [queue](../crates/dogo-harness/src/runtime/queue.rs) 只允许各会话队首启动，跨会话共用未完成回合总量上限。[worker](../crates/dogo-harness/src/runtime/worker.rs) 出队后才加载最新历史与执行配置。
3. [TurnRunner](../crates/dogo-harness/src/runtime/turn/mod.rs) 组装本轮输入和断点。[step::run](../crates/dogo-harness/src/runtime/turn/step/mod.rs) 按策略选择任务对话或直接执行。
4. 开启调度时，先由[调度 Agent](../crates/dogo-harness/src/runtime/turn/supervisor/dialogue.rs)决定答复或分工。调用 `execute_agent` 或走直接执行路径时，[通用循环](../crates/dogo-agent/src/runtime.rs)通过 `Runtime` 回调驱动 `Session`。
5. 普通工具经 [dispatch](../crates/dogo-harness/src/tools/dispatch.rs) 复核权限、审批并记录结果。[事件](../crates/dogo-harness/src/events/mod.rs)转发公开正文和运行事实，[步骤审计](../crates/dogo-harness/src/events/step_log.rs)关联执行记录。
6. 调度模式下，成果和简报返回任务对话，由调度 Agent 决定交付或再分派。Worker 保存本轮历史并放行后续消息。空闲时才允许复盘。

### 统一调用入口、运行句柄与事件

[RunService::run](../crates/dogo-harness/src/runtime/submit.rs) 是本地 Rust 调用方的规范提交入口。它接收公开的 [RunRequest](../crates/dogo-harness/src/runtime/handle.rs) 和会话 ID，返回 [RunHandle](../crates/dogo-harness/src/runtime/handle.rs)。`enqueue`、`resume` 保留原回执行为，`chat` 保留同步等待语义；它们与 `run` 共用同一个受理、授权、去重和队列实现。

```rust
let run = service.run(conversation_id, RunRequest::new("检查报告"))?;
let mut events = run.subscribe();
let snapshot = run.wait().await?;
```

- 句柄提供 `id`、`conversation_id`、`status`、`wait`、`cancel`、`pause`、`steer`、`decide`、`resume` 和 `subscribe`。克隆句柄只增加等待者；丢弃句柄、等待 future 或订阅者都不会取消任务。
- `wait()` 在数据库保存和终态落库后返回现有会话快照。运行中重复提交会接回同一观察状态；原运行已结束时只返回终态句柄，`wait()` 明确返回冲突，不把当前会话快照伪装成原运行结果。
- 每次受理在入队前创建 [RunObservation](../crates/dogo-harness/src/events/run.rs)。排队取消、Worker 收尾、暂停、失败和服务关闭都只结束一次观察状态；恢复同一 Run 会创建新的观察周期。
- [RunEvents](../crates/dogo-harness/src/events/run.rs) 提供带序号的排队、启动、步骤、推理、公开正文、工具、审批和终态事件。晚订阅者先收到保留的生命周期事件；正文增量只实时发送。慢订阅者会收到 `Lagged`，随后从保留记录补齐生命周期和终态。
- 事件不包含模型完整回复、工具参数原文或工具输出原文。审批事件是唯一携带审批卡的例外，供句柄按审批 ID 调用 `decide()`。独立执行仅传回结构化简报，正文和推理不进入主会话。
- `RunService::attach(conversation_id, run_id)` 可以接回已受理运行：活动运行返回可等待句柄，已结束运行只返回终态。调用方不再需要保存提交时的句柄才能继续控制或观察。
- `RunService::subscribe()` 返回不保留历史的 [RunServiceEvents](../crates/dogo-harness/src/events/run.rs)，只供传输层唤醒和路由。运行外的变更选择和会话修改通过 `StateChanged` 通知；活动运行同时写入自身事件历史。

## 从消息到写回

```mermaid
flowchart TD
    client["SwiftUI 私有管道"] --> api["api · 传输与访问控制"]
    api --> runtime["runtime · 受理、排队、暂停和提交"]
    runtime --> turn["TurnRunner · 加载历史与恢复点"]
    turn -->|启用调度| dialogue["调度 Agent · 任务对话"]
    turn -->|关闭调度或外部 CLI| core["dogo-agent · 执行循环"]
    dialogue -->|execute_agent| core
    dialogue -->|assign_agent / review_agent / parallel_agents| independent["独立执行、复核或并行分工"]
    independent -->|report| dialogue
    core -->|delivery| dialogue
    core --> session["Session · 输入、工具和核验"]
    core --> model["ModelRequest · 选连接、认证与重试"]
    model --> ai["dogo-ai · 请求与响应协议"]
    session -->|按条件检查| check["调度 Agent · 过程检查"]
    check -->|继续、纠偏或分派| session
    check -->|按需分工| independent
    independent -->|简报| check
    session -.-> compression["plugins/compression"]
    session --> tools["tools · 复核授权、执行和审计"]
    independent --> tools
    tools --> mcp["dogo-mcp · 远端工具调用"]
    tools --> workspace["workspace · 受控目录、隔离副本和合并"]
    dialogue -->|公开正文| save["Worker · 提交会话消息"]
    core -->|直接执行时| save
    save --> store["dogo-storage · SQLite 事务"]
    tools --> store
    store -.-> review["空闲复盘 · 按任务读取轨迹"]
```

| 需求 | 从哪里改 | 必须保持的行为 |
| --- | --- | --- |
| 新消息入口、重试 | [submit](../crates/dogo-harness/src/runtime/submit.rs) | 共用受理和去重逻辑。管道错误映射留在 [api](../apps/server/src/api/mod.rs) |
| 本轮引导 | [受理](../crates/dogo-harness/src/runtime/steering.rs) 和 [会话输入](../crates/dogo-harness/src/session/steering.rs) | 锁内核对会话与队首 Run。调度 Agent 优先处理新要求，旧回答与新指令的接收互斥 |
| 会话调度 | [queue](../crates/dogo-harness/src/runtime/queue.rs) | 每个会话只启动队首，不同会话独立推进。运行和排队合计默认最多 16 个回合 |
| 模型请求与项目优先级 | [concurrency](../crates/dogo-harness/src/llm/concurrency.rs) | 同时满足全局和来源上限的请求才参与排序。取最新项目优先级，每等满 30 秒加 1 分，同分时先即时讨论再按入队顺序。取消等待或释放请求时归还相应名额 |
| 执行开始、取消、保存 | [worker](../crates/dogo-harness/src/runtime/worker.rs) 与 [control](../crates/dogo-harness/src/runtime/control.rs) | 出队后加载历史与当时的执行配置。队列锁不跨越推理、审批和子任务等待 |
| 工具何时可见、何时执行 | [snapshot](../crates/dogo-harness/src/tools/snapshot.rs)、[access](../crates/dogo-harness/src/tools/access.rs)、[dispatch](../crates/dogo-harness/src/tools/dispatch.rs) | 推理快照限定上限。调用时复核授权，等待审批或连接名额后再核对 |
| 接入新推理协议 | [Model](../crates/dogo-ai/src/lib.rs)、[http](../crates/dogo-ai/src/http.rs) | 通过 `ModelInput` 接收请求。保留调用 ID、参数原文、流式输出与用量。缺少流结束标记时不能执行工具 |
| 接入新模型账户或本机 CLI | [模型引用及能力](../crates/dogo-harness/src/model.rs)、[llm](../crates/dogo-harness/src/llm/mod.rs) | 复用通用协议。登录、路由、凭据、超时和回退留在宿主。切换模型时不回放原模型的私有推理。新来源要在[来源分组](../crates/dogo-harness/src/llm/sources.rs)和[启用范围](../crates/dogo-harness/src/config/sources.rs)中各占一项 |
| 模型来源面板与启用范围 | [api/models](../apps/server/src/api/models.rs)、[ProviderManager](../apps/desktop/Sources/Settings/ProviderManager.swift) | `choices()` 只返回已启用模型。取消勾选后，模型退出用户选择和执行分工的候选列表，也不再接收新的后台复盘请求。API 连接的模型由连接自身的列表决定 |

### 分发可选扩展

`extensions/` 可贡献技能模板。构建时[资源脚本](../resources/build_assets.py)校验清单和 Markdown，再生成桌面应用的模板目录。卸下模板不会清除已安装技能。

### 需要 DogO 原生执行的工具

[ToolResources](../crates/dogo-harness/src/tools/resources.rs) 管理跨回合资源。[ToolRouter](../crates/dogo-harness/src/tools/router.rs) 为本次推理绑定内置工具和已获授权的 MCP 连接。阶段与模型裁剪清单后，只能调用保留下来的普通工具。[分派器](../crates/dogo-harness/src/tools/dispatch.rs) 复核当前授权，执行[参数策略](规划/工具调用策略.md)和审批。后续的插件贡献与工具搜索见[分阶段规划](规划/工具体系与插件演进.md)。

桌面端在「设置 → 工具与权限 → 访问权限」设置全局默认值，当前会话可覆盖。自动任务取全局与会话中的较严权限，完成回传只允许通知。运行中更改由[控制通道](../crates/dogo-harness/src/runtime/control.rs)传递，每个工具在执行前按调用快照与当前权限的交集复核。审批不能恢复已收回的权限。

| 模式 | 行为 |
|---|---|
| 只读 | 文件读取与搜索可用，关闭命令、写入、MCP 和桌面工具 |
| 手动审批 | 每次命令、写入、MCP 调用及有副作用的桌面操作单独确认 |
| 工作区信任 | 助手已获读写和命令授权时，本地前台命令默认在沙箱内自动执行，可修改和删除工作区文件。显式拒绝和询问优先。执行者可用 `host_access: true` 逐次申请宿主执行，强制隔离时禁止。失败不自动重跑。后台服务、删除文件工具、可写 MCP 和有副作用的桌面操作需确认 |
| 完全放行 | 执行者已授权的本地命令可免确认。未强制隔离时可访问工作区外文件和网络，限可信任务 |

显式拒绝、强制审批、工具开关、强制隔离、后台服务及外部执行确认始终生效。沙箱允许项目脚本在工作目录内写入，包括修改或删除文件。沙箱内可能无法访问宿主工具链、缓存及网络，执行失败不会自动转到宿主。

1. 参照 [文件工具](../crates/dogo-harness/src/tools/builtin/workspace.rs) 定义 `Builtin`，同时声明名称、参数、`Access`、`Effect` 与处理函数。先复用现有权限和执行效果。
2. 将定义加到 [TOOLS](../crates/dogo-harness/src/tools/builtin/mod.rs)。每步路由从这张表收集可用内置工具。只读中断判定取自同一处的执行效果。新增独立权限时还需要定义默认值、项目限制与设置入口。
3. 在 [工具测试](../crates/dogo-harness/src/tools/tests.rs) 验证有权、无权、推理后撤权和仅审查场景。对会修改文件的工具，还要覆盖写入失败和外部编辑。[宿主](../crates/dogo-harness/src/tools/outcome.rs)从执行器取得退出状态和审计摘要，使用 [ToolOutput](../crates/dogo-agent/src/outcome.rs) 传递结果。文件和命令正文不参与成功判定。

## 调度和恢复的检查点

1. [准备请求](../crates/dogo-harness/src/runtime/turn/step/inference.rs)时检查暂停状态、创建工具快照、准备上下文并按需调度。输入确定后按实际模型申请全局和来源名额。
2. [执行循环](../crates/dogo-agent/src/runtime.rs)调用模型，完成推理即释放并发名额。宿主先计量，循环校验工具调用 ID 和完成状态，随后宿主判断整批动作。
3. 普通工具执行前先写入含调用请求的检查点。工具层复核权限并记录执行结果，循环将结果按调用 ID 排回原顺序，再由宿主更新检查点。取消或缺失结果会撤回内存中的未配对请求。进程恢复时，以数据库审计和检查点为准。

开启调度后，`Supervisor::coordinate` 在收到补充时重新进入 `steer`。直接执行时由 `Runtime::before_step` 追加用户输入。每条带有本轮序号，供断点去重、窗口裁剪和页面分页使用，构造模型请求时剥离序号。收到新指令后，旧步骤等待中的审批和未启动的调用失效，正在执行的操作仍需按原调用 ID 返回结果。

主动停止时，[存储层](../crates/dogo-storage/src/sqlite/conversations.rs)在同一个事务中保存用户原话、补充指令、公开正文和取消状态。下一轮发「继续」与发送其他消息走相同的路径。[构造模型历史](../crates/dogo-harness/src/session/recovery.rs)时附上中断说明，注明尚未生效的补充指令。时间线保留原文，不展示这段额外说明。

调度模式的私有检查点仅供恢复原运行。普通追问不会加载已停止运行的私有交换。直接执行时，只有允许读取工具历史且助手、模型、服务地址和工作目录一致，[存储层](../crates/dogo-storage/src/sqlite/recovery.rs)才会为追问返回先前停止的检查点与调用记录。[会话层](../crates/dogo-harness/src/session/recovery.rs)保留已有结果，缺失的结果使用 Agent 的统一格式补齐。等待审批时取消的操作标记为未执行，中断的已知只读调用标记为失败，可能产生副作用的调用丢失回执时标记为结果未知。读取历史不会重放工具。底层恢复同一个 Run 时只跳过该 Run 自己的停止片段，成功提交后才替换它。其他回合的停止记录照常计入断点位置。

## 本地验证

运行 `zsh apps/desktop/tests/check-desktop.zsh` 验证工作区、模板、签名和桌面回归。运行 `cargo test --locked -p dogoharness --no-default-features` 检查无插件路径。
