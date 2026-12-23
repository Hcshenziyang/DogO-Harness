# DogO 开发分层

用一个例子定位改动。用户在项目会话里说“检查报告，按格式修订并复核”。项目决定报告在哪个目录，助手决定可用的工具和模型，Skill 说明报告应满足哪些条件。只有需要独立复核时，才为审查人创建单独的执行上下文。

## 工作区和依赖

```text
dogoharness/
├── crates/
│   ├── dogo-ai        模型协议和可选 HTTP 适配器
│   ├── dogo-agent     单助手执行循环
│   ├── dogo-harness   权限、计量、运行控制、恢复与模型路由
│   ├── dogo-skills    Skill 解析、依赖、流程与验收器
│   ├── dogo-memory    Markdown 入口、按需索引与版本检查
│   ├── dogo-mcp       服务发现、工具授权快照与远端调用
│   └── dogo-storage   SQLite、项目、文件和候选副本
├── apps/
│   ├── server         启动、HTTP、SSE 和桌面管道
│   ├── desktop        SwiftUI 客户端和 macOS 打包
│   └── web            浏览器界面和静态站点入口
├── plugins/            协作、交付、经验复用、预览、用量、计划、监视、交互终端、记忆和变更审阅
├── extensions/
│   ├── knowledge      个人知识库
│   ├── todo           待办清单
│   └── writing        单章创作与改稿
├── resources/         公共模板、渲染依赖、资源组装
├── docs/
└── Cargo.toml
```

根 [Cargo.toml](../Cargo.toml) 是虚拟工作区。服务程序仍叫 `dogoharness`，从根目录执行 `cargo run --locked -p dogoharness --no-default-features`。[桌面](../apps/desktop)和 [Web](../apps/web) 使用同一服务 API，分别用 Swift 和 JavaScript 开发。应用测试在各自的 `tests/` 下。

```mermaid
flowchart LR
    server["apps/server"] --> h["dogo-harness"]
    server --> store["dogo-storage"]
    h --> agent["dogo-agent"]
    agent --> ai["dogo-ai"]
    h --> ai
    server -.仅协作协议.-> agent
    server -.仅协作协议.-> ai
    h --> store
    h --> skills["dogo-skills"]
    h --> mem["dogo-memory"]
    h --> mcp["dogo-mcp"]
    store --> skills
    store --> mem
    store -->|仅记录和接口| mcp
```

箭头表示 Cargo 生产依赖。`dogo-agent` 单独使用时只依赖模型接口和序列化库。`dogo-storage` 实现文档与服务绑定接口，单独构建时不启用 MCP 客户端。`dogo-harness` 负责组合这些实现并检查实际执行权限。

| 包 | 负责什么 | 哪些决定留给调用方 |
| --- | --- | --- |
| [dogo-ai](../crates/dogo-ai/src/lib.rs) | 一次推理的输入、输出、正文增量、工具调用和用量。可选的 [HTTP 适配器](../crates/dogo-ai/src/http.rs) 支持 Chat Completions、Responses 和 oMLX | 连接、凭据、模型路由、并发和重试 |
| [dogo-agent](../crates/dogo-agent/src/runtime.rs) | 控制推理循环、发出生命周期事件、统一工具结果和错误格式、按调用 ID 配对历史 | 允许哪些工具、如何执行、是否需要审批、如何保存历史与验收结果 |
| [dogo-harness](../crates/dogo-harness/src/lib.rs) | 组合用户设置、模型路由、工具和队列，按授权执行并记录用量 | HTTP 错误映射和启动参数在服务端 |
| [dogo-skills](../crates/dogo-skills/src/lib.rs) | 解析 Skill 和流程，按成员名引用、验证步骤依赖和交付条件 | [宿主](../crates/dogo-harness/src/tools/skills/mod.rs)选择来源，检查成员和技能授权 |
| [dogo-memory](../crates/dogo-memory/src/lib.rs) | 入口文本、补充笔记索引、按名称读取、按版本更新 | 助手可见范围由宿主设定，[文件与事务](../crates/dogo-storage/src/documents.rs)由存储实现 |
| [dogo-mcp](../crates/dogo-mcp/src/lib.rs) | 连接、发现、工具授权和调用，区分未发出、明确失败和结果未知 | [BindingStore](../crates/dogo-mcp/src/bindings.rs) 只接收持久化授权，凭据由宿主管理 |
| [dogo-storage](../crates/dogo-storage/src/lib.rs) | 保存记录与检查点，处理文件边界、事务、候选副本和变更回滚 | [会话层](../crates/dogo-harness/src/session/mod.rs)按当前助手、模型和历史模式筛选上下文 |
| [apps/server](../apps/server/src/main.rs) | 组装数据库、模型和运行服务，处理桌面与网页协议 | 任务方法与业务交付要求由 Skill 声明 |

**选择一个入口。** 独立程序可以像[双工具示例](../crates/dogo-agent/examples/two_tools.rs)一样调用 `Agent::new` 和 `Agent::run`。每个会话传入自己的 `MessageHistory`。注册工具即允许调用，`parameters` 用于告诉模型参数形状，Rust 参数类型决定真实的反序列化约束。需要拒绝多余字段时使用 `#[serde(deny_unknown_fields)]`。这条路径不读取 DogO 的权限配置。

DogO 用 [Session](../crates/dogo-harness/src/runtime/turn/step/mod.rs) 实现同一个 `Runtime` 接口。固定助手、临时助手与独立审查人各有自己的会话状态，都调用 `dogo_agent::run_with_events`。显式要求自动拆分时，[规划请求](../plugins/collaboration/runtime/workflow/planning.rs)只生成计划，使用同一个 `Model` 契约，计划通过准入后才为成员开启回合。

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

普通工具逐项返回结果，其他调用仍可继续。[连续失败判断](../crates/dogo-harness/src/runtime/turn/step/progress.rs)、[外部写入重试保护](规划/工具调用策略.md#mcp-写入失去回执)和发布权限由宿主执行，审核与返工策略由交付插件提供。

## Harness 核心目录

`dogo-harness` 当前按以下职责组织。目录调整不改变 `dogo_harness::runs` 的既有公开入口，它仍别名到 `runtime`。

```text
src/
├── agent/       助手身份、配置、模型选择和能力授权
├── session/     会话加载、历史展示、补充指令和停止恢复
├── project/     项目与工作空间校验、候选变更的安全写回
├── runtime/     运行受理、队列、控制、Worker 和单助手回合
├── context/     模型输入裁剪和已授权历史的原文回看
├── tools/       工具路由、权限复核、审批、执行和审计
└── events/      Agent 生命周期输出与执行步骤审计关联
```

[会话状态](../crates/dogo-harness/src/runtime/status.rs)由运行时提供。`progress` 供会话查询，`timeline` 供 Web SSE 同步，`revisions` 供桌面事件管道对账。侧栏通过 `/api/activity` 读取活动，四条路径都可独立于全局监视运行。

普通对话走 `run → admit → queue → worker → TurnRunner → Session → dogo-agent`，工具调用通过快照和授权复核，再由会话和项目层保存结果。普通 `$技能名` 只附加指令。仅真实流程型 Skill、显式协作和有节点的恢复请求进入协作检查。编辑、重规划和恢复时再次验证任务需要的能力。未启用交付时只允许无需审核的只读或纯上下文分工。

### macOS 与 Web 源码位置

[桌面源文件](../apps/desktop/Sources)按职责分组。窗口与主题在 `App/`，数据模型、管道和共享状态在 `Core/`，消息与执行记录在 `Chat/`，检查器和后台进程在 `Inspector/`，设置与授权页面在 `Settings/`，Markdown 解析和渲染在 `Markdown/`。宿主侧的可见性与装配在 `Plugins/`，具体可选组件仍在仓库根目录的 `plugins/<id>/desktop/`。

[桌面构建](../apps/desktop/build.sh)和[独立构建清单](../scripts/build-profile.zsh)都递归读取 `Sources/`。测试与图标构建留在目录外，避免混入应用。详见[按修改范围定位代码](DESKTOP_UI_REDESIGN.md#五按修改范围定位代码)。Web 维持现有结构，后续安排见 [Web 客户端目录整理待办](规划/Web客户端目录整理.md)。

### 基础管理与本地数据

[基础管理清单](规划/最小Harness基础管理与对话待办.md)覆盖默认构建。历史提问的分支由 [session/history](../crates/dogo-harness/src/session/history.rs) 校验原文和位置，[存储层](../crates/dogo-storage/src/sqlite/regeneration.rs)在一次事务中写入新会话和公开正文。桌面端默认传入 branch=true，将同一组会话标记为可切换的分支。分组仅用于展示，各分支有独立的历史、审批和运行队列。管理端按需通过 timeline=true 读取最近 100 个工具步骤的摘要，执行追踪保留完整记录，分支不复制源任务。新问题复用普通提交、审批和运行队列。会话迁移与项目删除共用 [rebind_chat](../crates/dogo-storage/src/sqlite/conversations.rs)。

本地备份和恢复仅经[桌面私有管道](../apps/server/src/api/pipe.rs)受理。恢复先停止受理并关闭插件和运行服务，再由[存储层](../crates/dogo-storage/src/sqlite/backup.rs)校验副本、保留原数据备份和替换数据。客户端暂停旧窗口写入，恢复成功后退出。

### 可选功能的构建与启动

日常桌面和 Web 缺省使用最小构建。Swift 不编入插件源文件，Web 不复制插件目录，随应用分发的服务关闭 Cargo 默认特性。显式选择 Full 才可恢复整套组件。直接执行 Cargo 的默认构建仍包含服务端插件，供完整回归使用。详见[日常客户端范围与验收](验收/Harness核心收敛与日常客户端.md)。

[服务端清单](../apps/server/src/plugins/mod.rs)按 Cargo feature 编译服务端实现。启动时解析 [功能开关](../apps/server/src/plugins/features.rs)，再按连接权限挂载路由和后台任务。管理功能只挂载到桌面管道或开启管理权限的 HTTP 服务。普通工具始终复核授权。

| 插件 | 实现与运行边界 |
| --- | --- |
| [经验复用](../plugins/experience) | 读取成功记录生成技能草稿，用户确认后走普通安装路径。固化角色检查节点版本，重新构造助手配置，不继承工具授权 |
| [协作](../plugins/collaboration) | 规划、分工、任务图变更、隔离委派、交接及合并。关闭后任务图仍可读取，单次只读委派仍由宿主执行 |
| [交付](../plugins/delivery) | 可单独使用 `POST /api/delivery/check` 检查文本。配合协作进行候选复核、审查与返工。[发布前检查](../plugins/delivery/runtime/publication.rs)同步完成，安全写回由项目层处理 |
| [HTML 预览](../plugins/html_preview/desktop/HTMLPreview.swift) | SwiftUI 本地组件。仅当预览已编译且功能开启时展示，普通 Markdown 始终可用 |
| [用量统计](../plugins/usage/server.rs) | 查询和面板可移除。原始计量、SQLite 聚合查询和供应商设置保留，未启用时不请求用量 |
| [全局运行监视](../plugins/monitor) | 仅管理端挂载只读 `GET /api/monitor`。SwiftUI、Web 面板按需轮询。[汇总与分页查询](../crates/dogo-storage/src/sqlite/monitor.rs)随监视功能编译，无后台订阅或写入 |
| [交互式终端](../plugins/terminal) | 插件挂载管理端 `/terminals` 路由，校验手动启动和输入。两端缺少组件时显示核心后台进程页 |
| [记忆与笔记](../plugins/memory) | 管理端项目笔记接口、记忆文档和助手记忆设置。模型注入和记忆工具随 `memory` 编译，仍受宿主授权限制 |
| [变更审阅](../plugins/change_review) | 管理端按需挂载 `POST /changes`，提供文件与变更段选择、撤销界面。核心保留同路径的只读查询和写回保护 |
| [计划任务](../plugins/scheduler/server.rs) | 插件持有触发器、配置、任务互斥锁和增删接口，调用 `RunService::run`。宿主提供目录校验、权限、队列和共享任务总览，存储层持久化计划 |

每次启动不会批量补跑。已到期的周期计划跳到下一周期，已到期的文件监视重新读取基线，过期的一次性任务记录提示并停止。插件关闭期间不轮询。文件名含 `.scheduler.lock` 的数据库独占锁仍由服务进程持有，保护整个数据库。它与插件内的撤销和轮询互斥锁用途不同。

客户端根据 `/api/capabilities` 的 `features` 及 `plugins` 和本地编译或加载结果确定入口。构建命令及验证范围见[三、四阶段复验](验收/第三四阶段-插件机制复验.md)、[监视插件验收](验收/第五阶段-全局运行监视.md)、[终端插件验收](验收/第五阶段-交互式终端.md)、[记忆插件验收](验收/第五阶段-记忆与笔记.md)和[变更审阅验收](验收/第五阶段-变更审阅.md)。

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
- [Web SSE](../apps/server/src/api/events.rs) 和桌面私有管道已改为事件驱动：SSE 收到相关事件后重新读取并发送原有时间线 JSON，桌面通知在 20ms 窗口内合并连续事件并用修订号做事件后对账，不再定时轮询。客户端协议和 `DOGO_EVENT` 唤醒格式不变。

### 记忆、权限与上下文

[上下文组装](../crates/dogo-harness/src/context/assemble.rs)在授权筛选和工作流交接后执行。每次请求先应用轮数及 KiB 约束，再按[本地预算](../crates/dogo-harness/src/context/budget.rs)整理可见历史。回合内冻结压缩位置，跨段、恢复、重规划或内存降档时重新评估。只缓存位置，不缓存原文或授权结果。工具调用与返回按对处理，早期对话按整轮裁剪，补充指令属于原轮次。原文回看沿用授权后、压缩前的编号。

[进度摘要](../crates/dogo-harness/src/context/summary.rs)从实际操作回执统计，不将回执视为交付成功。内存回退复用同一个模型请求和并发许可，不重执行工具。完整审查和协作阶段不启用额外的本地压缩。


- [插件](../plugins/memory)提供项目笔记接口及两端编辑入口。[存储层](../crates/dogo-storage/src/sqlite/documents.rs)始终同步助手指令，启用记忆后才同步记忆文档。宿主保留 `dogo-memory` 的文件作用域与版本检查。
- [权限快照](../crates/dogo-harness/src/tools/snapshot.rs)确定个人授权、项目 ID 和允许读取的文档。[模型适配](../crates/dogo-memory/src/model.rs)只拼接已授权的材料。[记忆工具](../crates/dogo-harness/src/tools/builtin/memory.rs)沿用宿主的调用分派、撤权复核和写入冲突检查。
- [上下文管理](../crates/dogo-harness/src/context/mod.rs)统一控制模型输入预算。关闭记忆时，裁剪、摘要和原文回看均跳过过去的记忆工具调用与配对结果，保留普通对话和持久化历史。

### Shell、后台进程与交互终端

- [Shell 工具](../crates/dogo-harness/src/tools/builtin/commands.rs)负责前台命令、审批和执行前的权限复核。沿用原有工具开关，关闭终端时不向模型开放长驻服务工具。
- [进程管理](../crates/dogo-harness/src/tools/terminal.rs)统一管理 PTY、项目归属、输出缓冲、持续授权检查和进程组回收。[管理端进程接口](../apps/server/src/api/processes.rs)仅支持列表、读取、停止和清除，不能写入输入或启动进程。
- [终端插件](../plugins/terminal/server.rs)通过公开的 `TerminalStart` 复用同一套进程管理。关闭面板只停止轮询。关闭插件需要重启，宿主在退出时回收进程。

### 运行策略与宿主边界

[服务端装配](../apps/server/src/plugins/mod.rs)负责产品开关、插件清单和客户端能力响应。它把已装配的插件转换为 [RunOptions](../crates/dogo-harness/src/runtime/mod.rs) 的记忆、后台进程、人工变更选择权限和可选[流程策略](../plugins/collaboration/runtime/mod.rs)。普通管理插件不会扩展工具权限。新增纯展示或统计功能无需修改 Harness 配置。

启用协作后，每个助手回合独立创建[步骤控制对象](../plugins/collaboration/runtime/policy.rs)，在新一轮模型请求前重新计算阶段和工具权限。规划纠错和汇总重试只在本回合保留。[核心进度](../crates/dogo-harness/src/runtime/turn/step/progress.rs)只根据工具结果判断是否停滞。[工具路由](../crates/dogo-harness/src/tools/router.rs)集中保留控制名称，避免关闭插件后被普通工具占用。

[回合接口](../crates/dogo-harness/src/runtime/turn/policy.rs)限定流程准备、步骤控制和输出检查。没有策略时普通工具和历史回看直接走宿主。恢复请求在受理时检查已存节点，普通新消息不查任务图。

[工具快照](../crates/dogo-harness/src/tools/snapshot.rs)按父助手授权声明 `delegate_task`。宿主处理[单次只读委派](../crates/dogo-harness/src/runtime/turn/step/delegation.rs)，[协作](../plugins/collaboration/runtime)负责规划、隔离委派和工具组合限制。[交付](../plugins/delivery/runtime)负责验证、复核和返工，单独启用时只挂载文本检查。宿主统一执行推理、记录用量、复核授权、隔离子回合及写回文件。[分层测试](../apps/server/tests/layers.rs)禁止 Harness 通过外部模块路径或协作、交付编译开关接入具体插件。

宿主仍理解请求里的工作流标识、受控子回合及审查状态，历史投影保留旧任务的只读展示。策略与宿主在同一进程内，插件有编译期访问权限，不能把它当作不受信任的第三方代码运行。新增普通插件参见[开发指南](../plugins/README.md)，构建与回退见[验收记录](验收/第五至七阶段-最小与完整构建.md)。

## 从消息到写回

```mermaid
flowchart TD
    client["SwiftUI 私有管道 · Web HTTP"] --> api["api · 传输与访问控制"]
    api --> runtime["runtime · 受理、排队、暂停和提交"]
    runtime --> turn["TurnRunner · 加载历史与恢复点"]
    turn --> core["dogo-agent · 单助手循环"]
    core -->|prepare| session["Session · 用量、快照、控制动作与验收"]
    core -->|complete| model["ModelRequest · 选连接、认证与重试"]
    model --> ai["dogo-ai · 请求与响应协议"]
    core -->|decide / execute / finish| session
    session --> tools["tools · 复核授权、执行和审计"]
    session -->|单次只读委派| child["Harness · 受控子回合"]
    session -. 协作开启 .-> team["collaboration · 规划、隔离委派与合并"]
    team --> child
    team -. 交付开启 .-> delivery["delivery · 评估、复核与返工"]
    team --> rules["dogo-skills · 计划与验收规则"]
    delivery --> rules
    session --> store["dogo-storage · SQLite 事务"]
    tools -. 记忆开启 .-> mem["dogo-memory · 补充笔记"]
    tools --> mcp["dogo-mcp · 远端工具调用"]
    tools --> store
    runtime --> store
    tools --> workspace["workspace · 受控目录、候选副本和发布"]
    store --> workspace
```

图中虚线表示按需启用的功能。管理接口也可直接查询助手、项目和工具配置。跨模块的显式依赖见 [分层测试](../apps/server/tests/layers.rs)，[main.rs](../apps/server/src/main.rs) 负责组装启动配置、数据库、模型客户端、运行服务和传输入口。

| 需求 | 从哪里改 | 必须保持的行为 |
| --- | --- | --- |
| 新消息入口、定时触发、重试 | [submit](../crates/dogo-harness/src/runtime/submit.rs) 与 [jobs](../plugins/scheduler/server.rs) | 共用受理和去重逻辑。HTTP 错误码留在 [api](../apps/server/src/api/mod.rs) |
| 本轮引导 | [受理](../crates/dogo-harness/src/runtime/steering.rs) 和 [会话输入](../crates/dogo-harness/src/session/steering.rs) | 锁内核对会话与队首 Run。主助手在工具结果配对后追加用户输入，旧回答与新指令的接收互斥 |
| 会话调度与项目优先级 | [queue](../crates/dogo-harness/src/runtime/queue.rs) 和 [早期队列机制图](任务队列机制.png) | 同一会话只取队首。空闲槽位按优先级和等待时间分配，项目间共享。图中末次请求禁止引导的规则已移除 |
| 执行开始、取消、保存 | [worker](../crates/dogo-harness/src/runtime/worker.rs) 与 [control](../crates/dogo-harness/src/runtime/control.rs) | 出队后加载历史与当时的助手设置。队列锁不跨越推理、审批和子任务等待 |
| 工具何时可见、何时执行 | [snapshot](../crates/dogo-harness/src/tools/snapshot.rs)、[access](../crates/dogo-harness/src/tools/access.rs)、[dispatch](../crates/dogo-harness/src/tools/dispatch.rs) | 推理快照限定上限。调用时复核授权，等待审批或连接名额后再核对 |
| 接入新推理协议 | [Model](../crates/dogo-ai/src/lib.rs)、[http](../crates/dogo-ai/src/http.rs) | 通过 `ModelInput` 接收请求。保留调用 ID、参数原文、流式输出与用量。缺少流结束标记时不能执行工具 |
| 接入新模型账户或本机 CLI | [模型引用及能力](../crates/dogo-harness/src/model.rs)、[llm](../crates/dogo-harness/src/llm/mod.rs) | 复用通用协议。登录、路由、凭据、超时和回退留在宿主。切换模型时不回放原模型的私有推理 |
| 流程节点、依赖与重做 | [workflow](../plugins/collaboration/runtime/workflow.rs) 与 [schedule](../plugins/collaboration/runtime/workflow/schedule.rs) | 返工时一起失效该分支的候选变更、基线、角色和交接内容 |
| 审查与写回 | [review](../plugins/delivery/runtime/review.rs)、[merge](../plugins/collaboration/runtime/workflow/merge.rs)、[publication](../crates/dogo-harness/src/project/publication.rs) | 核对候选版本、交付检查和裁决。最终保存前复核执行者、工作目录及权限，预览模式只记录变更 |

模型根据用户消息和名册选择协作方式。[分工解析](../plugins/collaboration/runtime/team.rs)只识别显式流程调用、解析计划。执行前检查成员授权、依赖和能力。需要确定的成员时，流程技能可以直接声明成员名或 ID。

[独立审查](../plugins/collaboration/runtime/workflow/inputs.rs)隔离其他人的意见。模型读取当前版本的原始文件，按任务或技能给出的标准提交裁决。内容如何解读、应列出哪些依据，由技能说明。可由程序验证的条件写入交付检查。扩展专用的测试与示例跟随扩展目录，通用回归不依赖具体扩展。

## 新增能力时先确定归属

### 只改变工作方法或报告格式

把步骤和验收条件写在 `SKILL.md`。已有检查能表达的格式要求留在 Skill。例如要求 `report.json` 是含 `summary` 的 JSON 对象，可以给交付步骤加入以下字段。

```json
{
  "check": {
    "path": "report.json",
    "validators": [
      {"kind": "file_exists"},
      {"kind": "json_object", "keys": ["summary"]}
    ]
  }
}
```

只有跨场景的新检查能力才扩展 [Validator](../crates/dogo-skills/src/validation.rs) 的声明、参数校验、执行和测试。[Delivery](../plugins/delivery/runtime/mod.rs) 连接受控读取、基线与模型反馈。命令验证使用已配置的命令，流程文件不能指定任意命令。

* **私人或项目技能**通过技能管理器安装。项目目录与全局目录的扫描、同名优先级和超时在 [library](../crates/dogo-harness/src/tools/skills/library.rs) 管理。全局技能按助手显式绑定。加载正文时还要复核依赖。
* **通用模板**在 [resources/templates](../resources/templates) 中维护。领域规则放入各自的扩展。选择模板只生成可编辑草稿。
* **有独立数据和读写接口的能力**可以由 MCP 服务提供，Skill 说明怎样使用。两者独立绑定，撤销授权、卸载技能和删除服务数据是不同操作。外部副作用由服务处理。

### 分发可选扩展

每个扩展在 [extensions](../extensions) 下占一个目录。例如 [待办](../extensions/todo) 包含 `SKILL.md` 和一份 `extension.json`。

```json
{"entries":[{"id":"todo","title":"待办管理 · 任务清单","suggestName":true,"file":"SKILL.md"}]}
```

同一扩展包含多个模板时，省略 `file`，每条记录读取 `<id>/SKILL.md`，见[写作扩展](../extensions/writing/extension.json)。扩展只能贡献这些文档。新增其他目录、命令、凭据或程序文件不会使其获得执行能力。ID 不能与其他模板重名，正文上限为 64 KiB。

[资源组装](../resources/build_assets.py)按目录名扫描，在桌面构建和 Web 服务启动时生成同一份清单和正文。移出扩展目录并重新构建桌面、重启 Web 或重新导出静态文件即可撤下模板。已安装的技能、历史记录、用户文件和独立的 MCP 授权会保留。要停止已安装技能的使用，需在助手设置中取消绑定或卸载。

```sh
python3 resources/tests/resources_test.py
python3 resources/build_assets.py web target/web
```

静态导出只接受新目录或空目录。服务端与通用库均不按扩展名分支。

### 需要 DogO 原生执行的工具

[ToolResources](../crates/dogo-harness/src/tools/resources.rs) 管理跨回合资源。[ToolRouter](../crates/dogo-harness/src/tools/router.rs) 为本次推理绑定内置工具和已获授权的 MCP 连接。阶段与模型裁剪清单后，只能调用保留下来的普通工具。[分派器](../crates/dogo-harness/src/tools/dispatch.rs) 复核当前授权，执行[参数策略](规划/工具调用策略.md)和审批。后续的插件贡献与工具搜索见[分阶段规划](规划/工具体系与插件演进.md)。

桌面端在「设置 → 权限与安全」设置全局和助手默认值，输入框可覆盖当前会话。默认值按数据目录写入 macOS 偏好设置，不随数据库备份迁移。会话覆盖仅在本次应用运行期间共享。优先级为会话、助手、全局，未配置时使用工作区信任。提交时把 [permission_mode](../crates/dogo-harness/src/tools/permission.rs) 固定到请求，排队、引导和恢复不改变原任务模式。HTTP 端拒绝该字段，不传时沿用原有授权流程。

| 模式 | 行为 |
|---|---|
| 只读 | 文件读取与搜索可用，关闭命令、写入、委派、协作流程及 MCP |
| 手动审批 | 每次命令、写入和 MCP 调用单独确认 |
| 工作区信任 | 助手已获读写和命令授权时，本地前台命令默认在沙箱内自动执行，可修改和删除工作区文件。显式拒绝和询问优先。主助手可用 `host_access: true` 逐次申请宿主执行，强制隔离时禁止。失败不自动重跑。后台服务、删除文件工具和可写 MCP 调用需确认 |
| 完全放行 | 主助手已授权的本地命令可免确认。未强制隔离时可访问工作区外文件和网络，限可信任务 |

显式拒绝、强制审批、工具开关、强制隔离及外部执行确认始终生效。沙箱允许项目脚本在工作目录内写入，包括修改或删除文件。沙箱内可能无法访问宿主工具链、缓存及网络，执行失败不会自动转到宿主。

1. 参照 [文件工具](../crates/dogo-harness/src/tools/builtin/workspace.rs) 定义 `Builtin`，同时声明名称、参数、`Access`、`Effect` 与处理函数。先复用现有权限和执行效果。
2. 将定义加到 [TOOLS](../crates/dogo-harness/src/tools/builtin/mod.rs)。每步路由从这张表收集可用内置工具。只读中断判定取自同一处的执行效果。新增独立权限时还需要定义默认值、项目限制、临时角色行为与设置入口。
3. 在 [工具测试](../crates/dogo-harness/src/tools/tests.rs) 验证有权、无权、推理后撤权和仅审查场景。对会修改文件的工具，还要覆盖写入失败和外部编辑。[宿主](../crates/dogo-harness/src/tools/outcome.rs)从执行器取得退出状态和审计摘要，使用 [ToolOutput](../crates/dogo-agent/src/outcome.rs) 传递结果。文件和命令正文不参与成功判定。
4. 创建子会话的委派走 [children](../crates/dogo-harness/src/runtime/turn/children.rs)。外部 MCP 走 [连接身份检查](../crates/dogo-mcp/src/client/mod.rs)。两者分别拥有生命周期和授权条件。

## 调度和恢复的检查点

1. [准备请求](../crates/dogo-harness/src/runtime/turn/step/inference.rs)时检查暂停状态，获取全局模型并发名额，创建工具快照，再按上下文窗口裁剪输入。
2. [执行循环](../crates/dogo-agent/src/runtime.rs)调用模型，完成推理即释放两个名额。宿主先计量并检查临时角色权限，循环校验工具调用 ID 和完成状态，随后宿主判断整批动作。
3. 普通工具执行前先写入含调用请求的检查点。工具层复核权限并记录执行结果，循环将结果按调用 ID 排回原顺序，再由宿主更新检查点。取消或缺失结果会撤回内存中的未配对请求。进程恢复时，以数据库审计和检查点为准。
4. [验收](../plugins/delivery/runtime/completion.rs)可以要求修订。重新推理时重新检查工具权限。最终是否发布仍由宿主决定。

同一运行中的补充消息通过 `Runtime::before_step` 写入主助手历史。每条带有本轮序号，供断点去重、窗口裁剪和页面分页使用，构造模型请求时剥离序号。收到新指令后，旧步骤等待中的审批和未启动的调用失效，正在执行的操作仍需按原调用 ID 返回结果。子助手只读自己的历史。

主动停止时，[存储层](../crates/dogo-storage/src/sqlite/conversations.rs)在同一个事务中保存用户原话、补充指令、公开正文和取消状态。下一轮发「继续」与发送其他消息走相同的路径。[构造模型历史](../crates/dogo-harness/src/session/recovery.rs)时附上中断说明，注明尚未生效的补充指令。时间线保留原文，不展示这段额外说明。

在允许读取工具历史且助手、模型、服务地址和工作目录一致时，[存储层](../crates/dogo-storage/src/sqlite/recovery.rs)返回检查点和最后一批调用的记录。[会话层](../crates/dogo-harness/src/session/recovery.rs)保留已有结果，缺失的结果使用 Agent 的统一格式补齐。等待审批时取消的操作标记为未执行，中断的已知只读调用标记为失败，可能产生副作用的调用丢失回执时标记为结果未知。读取历史不会重放工具。底层恢复同一个 Run 时只跳过该 Run 自己的停止片段，成功提交后才替换它。其他回合的停止记录照常计入断点位置。

新增控制动作时同时检查 [prompt](../crates/dogo-harness/src/runtime/turn/step/prompt.rs) 对模型开放了什么，以及 [policy](../plugins/collaboration/runtime/policy.rs) 对混合调用、规划和审查阶段的处理。

* [inputs](../plugins/collaboration/runtime/workflow/inputs.rs) 准备候选文件与可见材料，计算完整输入的指纹。[attempt](../plugins/collaboration/runtime/workflow/attempt.rs) 仅复用指纹一致的结果。独立审查人可见的提示会隐藏其他成员的结论，不能用这份删减后的提示替代恢复校验。
* [候选副本](../crates/dogo-storage/src/workspace/candidates.rs) 在原目录之外生成和合并。版本冲突可以提交给配置的合并助手。路径拒绝会停止交付。[发布](../crates/dogo-storage/src/workspace/publication.rs) 负责最终核对和失败回滚，记录变更的回调由上层提供。
* [变更记录](../crates/dogo-storage/src/sqlite/changes.rs)保留文件版本、内容和选段。管理端始终可查询列表与差异。仅预览模式由[发布流程](../crates/dogo-harness/src/project/publication.rs)决定，插件关闭时待确认内容继续保留。
* [变更审阅插件](../plugins/change_review/server.rs)只提交文件 ID、版本和保留的变更段编号。[运行服务](../crates/dogo-harness/src/runtime/control.rs)检查功能开关并与队列受理互斥，存储层按原记录重建目标内容，复核目录绑定、任务状态、读写权限、记录版本和磁盘内容。
* 普通工具已完成的直接写入会保留，后续回合失败不会自动撤销。协作候选文件在通过审查后随回合提交。命令、外部编辑器和 MCP 产生的副作用不属于这套回滚范围。

## 本地验证

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo run --locked -p dogo-agent --example two_tools
cargo test --locked -p dogo-agent
cargo test --locked -p dogo-ai --features http
cargo test --locked --test layers --test agent_protocol
cargo test --locked --workspace
```

分层测试用 Cargo 元数据检查包依赖，用语法树检查服务端和执行层的显式导入，还会单独构建依赖树以检查可选特性。宏生成的调用和实际运行时行为需要集成测试覆盖。新增顶层模块时，在测试里说明它能依赖哪些模块。

macOS 上运行 `DOGO_BROWSER_TESTS=1 zsh apps/desktop/tests/check-desktop.zsh` 可加入浏览器、打包、签名校验、Markdown 与 Swift 回归。它会重建 `target/desktop-build/` 中的签名缓存，不替换系统应用。浏览器依赖、升级恢复与可选的真实模型测试见 [README](../README.md#桌面测试)。
