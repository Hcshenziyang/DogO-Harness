# DogO 开发分层

接口说明见[会话触发与插件接口](规划/会话触发与插件接口.md)，涵盖会话投递、仅通知和异步分派。后续能力见 [Computer Use 与个人助理路线](规划/Computer-Use与个人助理路线.md)。下文描述当前实现。

## 工作区和依赖

[SwiftUI](../apps/desktop/Sources) 是唯一客户端。它启动 [dogoharness](../apps/server/src/main.rs) 并传入 `--stdio`。每个请求由[管道](../apps/server/src/api/pipe.rs)解码为进程内路由调用，使用 Axum 分发，不启动 HTTP API 监听器。模型请求、MCP 连接和账号登录仍可使用网络。

[管道调度](规划/桌面通信与请求调度优化.md)按请求编号分发响应，控制请求保留独立名额。等待模型时不占用读写循环。备份和恢复独占服务。数据库版本、分页协议和正文可见性见[SQLite 存储与搜索](规划/SQLite存储与会话搜索优化.md)。

| 包 | 负责什么 | 哪些决定留给调用方 |
| --- | --- | --- |
| [dogo-ai](../crates/dogo-ai/src/lib.rs) | 一次推理的输入、输出、正文增量、工具调用和用量。可选的 [HTTP 适配器](../crates/dogo-ai/src/http.rs) 支持 Chat Completions、Responses 和 oMLX | 连接、凭据、模型路由、并发和重试 |
| [dogo-agent](../crates/dogo-agent/src/runtime.rs) | 控制推理循环、发出生命周期事件、统一工具结果和错误格式、按调用 ID 配对历史 | 允许哪些工具、如何执行、是否需要审批、如何保存历史与验收结果 |
| [dogo-harness](../crates/dogo-harness/src/lib.rs) | 组合用户设置、模型路由、工具和队列，按授权执行并记录用量 | 管道错误映射和启动参数在服务端 |
| [dogo-skills](../crates/dogo-skills/src/lib.rs) | 解析 Skill 和流程，按成员名引用、验证步骤依赖和交付条件 | [宿主](../crates/dogo-harness/src/tools/skills/mod.rs)选择来源，检查成员和技能授权 |
| [dogo-memory](../crates/dogo-memory/src/lib.rs) | 入口文本、补充笔记索引、按名称读取、按版本更新 | 助手可见范围由宿主设定，[文件与事务](../crates/dogo-storage/src/documents.rs)由存储实现 |
| [dogo-mcp](../crates/dogo-mcp/src/lib.rs) | 连接、发现、工具授权和调用，区分未发出、明确失败和结果未知 | [BindingStore](../crates/dogo-mcp/src/bindings.rs) 只接收持久化授权，凭据由宿主管理 |
| [dogo-storage](../crates/dogo-storage/src/lib.rs) | 保存记录与检查点，处理文件边界、事务、候选副本和变更回滚 | [会话层](../crates/dogo-harness/src/session/mod.rs)按当前助手、模型和历史模式筛选上下文 |
| [dogo-plugin-api](../crates/dogo-plugin-api/src/lib.rs) | 提供插件描述、受限端口、压缩输入、路由结果及退出约定 | Server 绑定来源、管理后台任务和处理编译开关 |
| [apps/server](../apps/server/src/main.rs) | 组装数据库、模型和运行服务，处理桌面管道协议 | 装配协作室、压缩策略、启动问候和定时任务 |

### 长任务与窗口操作

- [进展检测](../crates/dogo-harness/src/runtime/turn/step/progress.rs)在一批工具结果写入断点后判断重复。连续 3 批全部重复或 6 批至少四分之三重复，会要求重新规划。达到 6 批或 12 批时自动暂停。纯读取即便内容不同，连续 24 批也会提醒，48 批会暂停。用户补充指令和有效写入会重置计数。
- [压缩插件](../plugins/compression/compact.rs)裁掉完整的旧读取批次时，同步移除该批次关联的 Responses 推理项，保留混合批次、近期输入和原始断点。
- [执行追踪](../apps/desktop/Sources/Chat/RunHistory.swift)按任务最多加载最近 40 步，用步骤 ID 增量刷新或向前翻页。请求数和用量汇总覆盖整个任务。
- [Computer Use](../crates/dogo-harness/src/tools/computer.rs) 由助手工具设置单独授权。每次组装工具清单、执行和领取操作时检查授权。后台只发步骤标识，桌面进程从本地管道领取参数，标准版由[桌面插件](../plugins/computer-use/README.md)管理 Cua Driver、悬浮预览和运行清理。精简版沿用[原生窗口操作](../apps/desktop/Sources/Core/ComputerSession.swift)。窗口引用只在本次运行内有效。

### 观察、控制与工具结果

[EventSink](../crates/dogo-agent/src/event.rs) 同步观察一次运行。每步最多一次推理，流式正文由 `TextDelta` 转发。每次模型请求独立跟踪 `has_output()`，发出过正文就不会静默重试。DogO 只把主助手的正文送入当前会话。工具开始、进度和结束由实际执行器发出，并发调用按 `call_id` 关联。取消时没有收到结果的调用不补造 `ToolFinished`，观察者可在 `AgentFinished` 清理未完成的记录。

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
├── agent/       助手身份、配置、模型选择和能力授权
├── session/     会话加载、历史展示、补充指令和停止恢复
├── project/     项目与工作空间校验、候选变更的安全写回
├── runtime/     运行受理、队列、控制、Worker 和单助手回合
├── context/     显式窗口限制、策略接入和已授权历史的原文回看
├── tools/       工具路由、权限复核、审批、执行和审计
└── events/      Agent 生命周期输出与执行步骤审计关联
```

[会话状态](../crates/dogo-harness/src/runtime/status.rs)提供进度与修订号。[事件通知](../apps/server/src/api/events.rs)合并同一会话的变化，客户端按会话 ID 重新读取状态。

### macOS 源码位置

窗口与主题在 `App/`，数据模型、管道和共享状态在 `Core/`，消息与执行记录在 `Chat/`，检查器和后台进程在 `Inspector/`，设置在 `Settings/`，正文渲染在 `Markdown/`。

### 基础管理与本地数据

[基础管理清单](规划/最小Harness基础管理与对话待办.md)覆盖默认构建。历史提问的分支由 [session/branches](../crates/dogo-harness/src/session/branches.rs) 校验原文和位置，[存储层](../crates/dogo-storage/src/sqlite/regeneration.rs)在一次事务中写入新会话和公开正文。桌面端默认传入 branch=true，将同一组会话标记为可切换的分支。[对话树插件](../plugins/conversation-tree/BranchTree.swift) 通过 branch_parent_id、branch_position 和 branch_start 定位父会话、父提问和子会话独有后缀；与委派任务分开，各分支有独立的历史、审批和运行队列。after 保留选中回答，prune 归档原记录并将前缀支线挂回新主线，不回滚工作目录。branch-summary 仅向默认模型提供分叉后的公开文本，不调用工具，返回结果经审核后只追加到上级输入草稿。管理端按需通过 timeline=true 读取最近 100 个工具步骤的摘要，执行追踪保留完整记录，分支不复制源任务。新问题复用普通提交、审批和运行队列。会话迁移与项目删除共用 [rebind_chat](../crates/dogo-storage/src/sqlite/conversations.rs)。

桌面侧栏和完整对话树共用 [BranchLayout](../plugins/conversation-tree/BranchLayout.swift)。[Workspace](../apps/desktop/Sources/Core/Workspace.swift) 以会话列表为准，按 ID 补充运行摘要，每条会话只有一行。同一项目、同一分支组内才建立父子关系，缺失父节点时支线仍可单独打开。搜索、归档和无插件构建平铺会话。[共同历史](../plugins/conversation-tree/BranchTranscript.swift)按本会话的 branch_start 折叠，返回上级时按 branch_position 分页定位原提问。折叠只影响窗口显示，不改变模型上下文、历史记录或草稿。

本地备份和恢复仅经[桌面私有管道](../apps/server/src/api/pipe.rs)受理。恢复先停止受理并关闭插件和运行服务，再由[存储层](../crates/dogo-storage/src/sqlite/backup.rs)校验副本、保留原数据备份和替换数据。客户端暂停旧窗口写入，恢复成功后退出。

桌面对话页按消息位置合并已提交的消息和[失败记录](../crates/dogo-storage/src/sqlite/transcript.rs)。失败片段不占用消息位置，重试沿用原运行 ID。公开进度与计时用于界面展示，模型专用推理字段留在原有隔离范围内。

### 会话协作室

[会话标题栏](../apps/desktop/Sources/Chat/ChatComponents.swift)按服务能力显示入口。[协作室](../plugins/collaboration/RoomHost.swift)在当前窗口打开，沿用原有 Workspace、助手目录、项目和管道。空白会话第一次开始协作时才建档。原会话仍可继续聊天，切回时按会话 ID 找回讨论。只有用户选择「带回会话」才会向原草稿追加文字。

[服务插件](../plugins/collaboration/server.rs)管理席位任务和取消。[输入组装](../plugins/collaboration/prompt.rs)只使用记录中固定的会话摘录、当轮分工与允许共享的回答。首轮独立作答互不可见，接力只看上一稿，追问与综合携带已完成的公开回答。提交流程不占用等待推理的桌面管道。

[自由讨论调度](../plugins/collaboration/free.rs)由协作室插件负责。常规对话只在当前任务成功保存一轮后消费下一步回执，项目研讨由服务端向任务图追加节点。两者共用席位校验、点名去重和轮数限制。每次全体提问重新计轮。首轮、全体追问和未到上限的接话只解析助手完稿末行的定向 @，按席号或唯一显示名合并下一批收件人。无人点名或接话达到三轮时由主持人综合。单独追问和综合不再触发新发言。常规对话沿用无工具询问，项目研讨沿用带权限上限的任务投递，成员不能自行创建新席位或改变授权。

Harness 通过 [ConversationPort](../crates/dogo-harness/src/session/records.rs) 校验会话和插件来源，[单次文本询问](../crates/dogo-harness/src/runtime/text.rs)复用助手指令、模型目录与并发限制。插件不取得 RunService 或工具执行权。[会话附属记录](../crates/dogo-storage/src/sqlite/session_records.rs)按来源、记录 ID 和会话校验归属，用修订号防止旧稿覆盖。记录进入原数据库备份，删除会话时级联删除，不写入 messages 或改动普通 Agent Loop。

### 项目研讨与协作

[项目编辑台](../plugins/collaboration/ProjectWorkspace.swift)与[运行详情](../plugins/collaboration/ProjectRun.swift)沿用协作室导航。项目任务由[服务端插件](../plugins/collaboration/projects/mod.rs)维护计划、节点、依赖、席位、返工和验收。桌面只提交用户动作，服务重启按持久化的回执对账。发起与追问用计划、节点和尝试编号组成稳定键。原会话不自动收到资料，每次综合只投递一个主持人任务。

[项目任务接口](../crates/dogo-harness/src/runtime/tasks.rs)在来源受限的 ConversationPort 内部复用 SessionPort 和原队列。子会话与投递、受限任务描述同事务创建。普通会话不可直接给私有任务续写或扩大权限。[工具上限](../crates/dogo-harness/src/tools/task.rs)限制路径、验收命令、材料引用和窗口。[任务执行](../crates/dogo-harness/src/runtime/turn/project_task.rs)按基线和上游增量重建工作副本，使用同一 Agent Loop。测试命令直接走普通工具审批和沙箱，不让模型替换命令或判断退出码。

[存储层](../crates/dogo-storage/src/sqlite/tasks.rs)分开保存插件记录、任务公开答案与候选版本。短通知沿用原有摘要，授权结果可由 read_task_result 分段读取。[合并与写回](../crates/dogo-harness/src/runtime/tasks/candidate.rs)只使用本计划成功节点的变更。写回与计划修订确认共享回滚边界。

[桌面队列](../crates/dogo-harness/src/tools/desktop.rs)跨回合和本机实例串行原生 AX 及 Cua Driver 操作。手动接管、超时和重定位规则见[桌面仲裁](../plugins/computer-use/README.md#桌面仲裁)。

### 会话触发与完成回传

[服务宿主](../apps/server/src/plugins/automation.rs)收到桌面权限快照后处理到期计划和未确认回传。启动问候使用首个窗口的本地日期。插件只取得限定来源和项目的 [SessionPort](../crates/dogo-harness/src/runtime/delivery.rs)。[存储层](../crates/dogo-storage/src/sqlite/deliveries.rs)在同一事务内登记投递、可选新会话、运行和回传约定。提交后 Harness 发布队列变化。通知不进入普通消息历史，默认不参与推理。

`delegate_task` 默认同步执行，显式异步模式创建同项目独立会话。出队时复核授权，子任务只读且不可再次委派。回传使用已提交的公开答复摘要，按来源运行和尝试编号去重，不恢复原助手的模型循环。

### 上下文压缩插件

[协作室](../plugins/collaboration/Cargo.toml)、[压缩](../plugins/compression/Cargo.toml)、[问候](../plugins/greeting/Cargo.toml)和[定时调度](../plugins/scheduler/Cargo.toml)分别是可独立测试的 Cargo 包，以 `SPEC` 作为注册入口。插件依赖 [dogo-plugin-api](../crates/dogo-plugin-api/src/lib.rs) 显式导出的协议，无法直接导入 Server 的状态或私有路由。需要后台任务的插件通过 `PluginContext` 获取带来源的会话端口、停机令牌并登记任务。压缩仅取得权限过滤后的 `CompressionInput`。最小构建保留工作区清单，按 Cargo 特性裁掉具体插件依赖。Swift 独有的插件仍由桌面构建脚本装配。

[服务装配](../apps/server/src/plugins/mod.rs)通过 [RunOptions](../crates/dogo-harness/src/runtime/mod.rs) 注入工厂。每个回合创建独立策略，Harness 不导入插件源码。插件和宿主在同一进程内，只加载受信任的编译期代码。

1. [历史过滤](../crates/dogo-harness/src/context/mod.rs)排除未授权的旧记忆调用和配对结果。[显式窗口](../crates/dogo-harness/src/context/window.rs)按助手设置限制轮数和大小，保留工具配对并剥离内部标记。
2. [插件](../plugins/compression/assemble.rs)只处理本次模型请求的副本。普通对话、追问、断点恢复和重新规划共享策略。按需缩短工具输出，生成历史摘录。oMLX 与远程模型使用独立的[分级预算](../plugins/compression/budget.rs)、[旧读取整理](../plugins/compression/compact.rs)和[进度摘要](../plugins/compression/summary.rs)。
3. 遇到 oMLX 预填充内存保护时，仅当尚未输出且可缩小输入时允许重试一次。[宿主](../crates/dogo-harness/src/context/assemble.rs)复用推理许可和工具快照，不重放工具。
4. 运行时用 `DOGO_FEATURE_COMPRESSION=0` 关闭，或编译时用 `--no-default-features` 排除。两种情况下都保留窗口硬限制与原文回看，关闭自动压缩、摘要和内存降载重试。

旧版工作流、已归档插件及 Web 端位于 `archive/plugins-web-c4cbbbb`。数据库中的旧记录保留。对话框恢复旧流程草稿时需要确认才能发送普通消息。

### 普通 Agent 对话执行路径

1. 传输层把消息交给 [submit](../crates/dogo-harness/src/runtime/submit.rs)，完成参数、助手、工作目录和重复请求检查。
2. [queue](../crates/dogo-harness/src/runtime/queue.rs) 按会话串行、跨会话共享名额；[worker](../crates/dogo-harness/src/runtime/worker.rs) 出队后才加载最新历史与助手设置。
3. [TurnRunner](../crates/dogo-harness/src/runtime/turn/mod.rs) 创建回合上下文并追加用户消息；普通对话不经过协作规划。
4. [Session](../crates/dogo-harness/src/runtime/turn/step/mod.rs) 实现 `dogo_agent::Runtime`；[推理准备](../crates/dogo-harness/src/runtime/turn/step/inference.rs) 调用 `context` 裁剪输入，再进入 `dogo_agent::run_with_events`。
5. 普通工具经 [dispatch](../crates/dogo-harness/src/tools/dispatch.rs) 复核权限、审批并记录结果；[events](../crates/dogo-harness/src/events/mod.rs) 转发公开正文和脱敏运行事实，[步骤审计](../crates/dogo-harness/src/events/step_log.rs) 关联执行记录。
6. Worker 保存本轮历史，必要时交由 [Publication](../crates/dogo-harness/src/project/publication.rs) 完成候选变更写回，再调度同会话的下一条消息。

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
- 事件不包含模型完整回复、工具参数原文或工具输出原文。审批事件是唯一携带审批卡的例外，供句柄按审批 ID 调用 `decide()`。子助手可以上报步骤和工具事实，但正文不会串流到父运行。
- `RunService::attach(conversation_id, run_id)` 可以接回已受理运行：活动运行返回可等待句柄，已结束运行只返回终态。调用方不再需要保存提交时的句柄才能继续控制或观察。
- `RunService::subscribe()` 返回不保留历史的 [RunServiceEvents](../crates/dogo-harness/src/events/run.rs)，只供传输层唤醒和路由。运行外的图编辑、变更选择、会话修改和临时角色转存通过 `StateChanged` 通知；活动运行同时写入自身事件历史。

## 从消息到写回

```mermaid
flowchart TD
    client["SwiftUI 私有管道"] --> api["api · 传输与访问控制"]
    api --> runtime["runtime · 受理、排队、暂停和提交"]
    runtime --> turn["TurnRunner · 加载历史与恢复点"]
    turn --> core["dogo-agent · 单助手循环"]
    core -->|prepare| session["Session · 用量、快照、控制动作与验收"]
    core -->|complete| model["ModelRequest · 选连接、认证与重试"]
    model --> ai["dogo-ai · 请求与响应协议"]
    core -->|decide / execute / finish| session
    session --> tools["tools · 复核授权、执行和审计"]
    session -->|单次只读委派| child["Harness · 受控子回合"]


    session -. 按需压缩 .-> compression["plugins/compression"]
session --> store["dogo-storage · SQLite 事务"]
tools --> mcp["dogo-mcp · 远端工具调用"]
    tools --> store
    runtime --> store
    tools --> workspace["workspace · 受控目录、候选副本和发布"]
    store --> workspace
```

| 需求 | 从哪里改 | 必须保持的行为 |
| --- | --- | --- |
| 新消息入口、重试 | [submit](../crates/dogo-harness/src/runtime/submit.rs) | 共用受理和去重逻辑。管道错误映射留在 [api](../apps/server/src/api/mod.rs) |
| 本轮引导 | [受理](../crates/dogo-harness/src/runtime/steering.rs) 和 [会话输入](../crates/dogo-harness/src/session/steering.rs) | 锁内核对会话与队首 Run。主助手在工具结果配对后追加用户输入，旧回答与新指令的接收互斥 |
| 会话调度与项目优先级 | [queue](../crates/dogo-harness/src/runtime/queue.rs) 和 [早期队列机制图](任务队列机制.png) | 同一会话只取队首。空闲槽位按优先级和等待时间分配，项目间共享。图中末次请求禁止引导的规则已移除 |
| 执行开始、取消、保存 | [worker](../crates/dogo-harness/src/runtime/worker.rs) 与 [control](../crates/dogo-harness/src/runtime/control.rs) | 出队后加载历史与当时的助手设置。队列锁不跨越推理、审批和子任务等待 |
| 工具何时可见、何时执行 | [snapshot](../crates/dogo-harness/src/tools/snapshot.rs)、[access](../crates/dogo-harness/src/tools/access.rs)、[dispatch](../crates/dogo-harness/src/tools/dispatch.rs) | 推理快照限定上限。调用时复核授权，等待审批或连接名额后再核对 |
| 接入新推理协议 | [Model](../crates/dogo-ai/src/lib.rs)、[http](../crates/dogo-ai/src/http.rs) | 通过 `ModelInput` 接收请求。保留调用 ID、参数原文、流式输出与用量。缺少流结束标记时不能执行工具 |
| 接入新模型账户或本机 CLI | [模型引用及能力](../crates/dogo-harness/src/model.rs)、[llm](../crates/dogo-harness/src/llm/mod.rs) | 复用通用协议。登录、路由、凭据、超时和回退留在宿主。切换模型时不回放原模型的私有推理。新来源要在[来源分组](../crates/dogo-harness/src/llm/sources.rs)和[披露范围](../crates/dogo-harness/src/config/sources.rs)中各占一项 |
| 模型来源面板与披露范围 | [api/models](../apps/server/src/api/models.rs)、[ProviderManager](../apps/desktop/Sources/Settings/ProviderManager.swift) | `choices()` 只返回已披露模型，隐藏的模型留在连接配置里供已保存的助手继续使用。API 连接的模型由连接自身的列表决定 |

### 分发可选扩展

`extensions/` 可贡献技能模板。构建时[资源脚本](../resources/build_assets.py)校验清单和 Markdown，再生成桌面应用的模板目录。卸下模板不会清除已安装技能。

### 需要 DogO 原生执行的工具

[ToolResources](../crates/dogo-harness/src/tools/resources.rs) 管理跨回合资源。[ToolRouter](../crates/dogo-harness/src/tools/router.rs) 为本次推理绑定内置工具和已获授权的 MCP 连接。阶段与模型裁剪清单后，只能调用保留下来的普通工具。[分派器](../crates/dogo-harness/src/tools/dispatch.rs) 复核当前授权，执行[参数策略](规划/工具调用策略.md)和审批。后续的插件贡献与工具搜索见[分阶段规划](规划/工具体系与插件演进.md)。

桌面端在「设置 → 权限与安全」设置全局和助手默认值，当前会话可覆盖。运行中更改由[控制通道](../crates/dogo-harness/src/runtime/control.rs)传递，已挂起的审批保留原规则，新的工具调用按最新权限复核。

| 模式 | 行为 |
|---|---|
| 只读 | 文件读取与搜索可用，关闭命令、写入、委派及 MCP |
| 手动审批 | 每次命令、写入和 MCP 调用单独确认 |
| 工作区信任 | 助手已获读写和命令授权时，本地前台命令默认在沙箱内自动执行，可修改和删除工作区文件。显式拒绝和询问优先。主助手可用 `host_access: true` 逐次申请宿主执行，强制隔离时禁止。失败不自动重跑。后台服务、删除文件工具和可写 MCP 调用需确认 |
| 完全放行 | 主助手已授权的本地命令可免确认。未强制隔离时可访问工作区外文件和网络，限可信任务 |

显式拒绝、强制审批、工具开关、强制隔离及外部执行确认始终生效。沙箱允许项目脚本在工作目录内写入，包括修改或删除文件。沙箱内可能无法访问宿主工具链、缓存及网络，执行失败不会自动转到宿主。

1. 参照 [文件工具](../crates/dogo-harness/src/tools/builtin/workspace.rs) 定义 `Builtin`，同时声明名称、参数、`Access`、`Effect` 与处理函数。先复用现有权限和执行效果。
2. 将定义加到 [TOOLS](../crates/dogo-harness/src/tools/builtin/mod.rs)。每步路由从这张表收集可用内置工具。只读中断判定取自同一处的执行效果。新增独立权限时还需要定义默认值、项目限制、临时角色行为与设置入口。
3. 在 [工具测试](../crates/dogo-harness/src/tools/tests.rs) 验证有权、无权、推理后撤权和仅审查场景。对会修改文件的工具，还要覆盖写入失败和外部编辑。[宿主](../crates/dogo-harness/src/tools/outcome.rs)从执行器取得退出状态和审计摘要，使用 [ToolOutput](../crates/dogo-agent/src/outcome.rs) 传递结果。文件和命令正文不参与成功判定。

## 调度和恢复的检查点

1. [准备请求](../crates/dogo-harness/src/runtime/turn/step/inference.rs)时检查暂停状态，获取全局模型并发名额，创建工具快照，再按上下文窗口裁剪输入。
2. [执行循环](../crates/dogo-agent/src/runtime.rs)调用模型，完成推理即释放两个名额。宿主先计量并检查临时角色权限，循环校验工具调用 ID 和完成状态，随后宿主判断整批动作。
3. 普通工具执行前先写入含调用请求的检查点。工具层复核权限并记录执行结果，循环将结果按调用 ID 排回原顺序，再由宿主更新检查点。取消或缺失结果会撤回内存中的未配对请求。进程恢复时，以数据库审计和检查点为准。

同一运行中的补充消息通过 `Runtime::before_step` 写入主助手历史。每条带有本轮序号，供断点去重、窗口裁剪和页面分页使用，构造模型请求时剥离序号。收到新指令后，旧步骤等待中的审批和未启动的调用失效，正在执行的操作仍需按原调用 ID 返回结果。子助手只读自己的历史。

主动停止时，[存储层](../crates/dogo-storage/src/sqlite/conversations.rs)在同一个事务中保存用户原话、补充指令、公开正文和取消状态。下一轮发「继续」与发送其他消息走相同的路径。[构造模型历史](../crates/dogo-harness/src/session/recovery.rs)时附上中断说明，注明尚未生效的补充指令。时间线保留原文，不展示这段额外说明。

在允许读取工具历史且助手、模型、服务地址和工作目录一致时，[存储层](../crates/dogo-storage/src/sqlite/recovery.rs)返回检查点和最后一批调用的记录。[会话层](../crates/dogo-harness/src/session/recovery.rs)保留已有结果，缺失的结果使用 Agent 的统一格式补齐。等待审批时取消的操作标记为未执行，中断的已知只读调用标记为失败，可能产生副作用的调用丢失回执时标记为结果未知。读取历史不会重放工具。底层恢复同一个 Run 时只跳过该 Run 自己的停止片段，成功提交后才替换它。其他回合的停止记录照常计入断点位置。

## 本地验证

运行 `zsh apps/desktop/tests/check-desktop.zsh` 验证工作区、模板、签名和桌面回归。运行 `cargo test --locked -p dogoharness --no-default-features` 检查无插件路径。
